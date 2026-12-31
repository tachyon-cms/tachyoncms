use serde::Serialize;
use serde_json::{Map, Value};
use time::format_description::BorrowedFormatItem;
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;

use uuid::Uuid;

use crate::schema::{
    BLOCK_ROW_KEYS, BlockSource, Condition, ConditionTest, Field, FieldKind, Link, RelationTo,
    SelectOption, data_fields, upload_node_key,
};

/// How many unknown fields one object lists by name before the rest are counted, so a body
/// of thousands of stray keys can't make an error list as large as itself.
const MAX_UNKNOWN: usize = 100;

/// How many errors one document lists before the rest are left out, so a body of millions
/// of bad rows can't make an answer many times its size. Lists stop being checked once
/// past it, so the rest are never built.
pub const MAX_ERRORS: usize = 1000;
const MORE_ERRORS: &str = "and more errors, not listed";

/// What the caller is told in place of every error about a field they can't read.
pub const HIDDEN_ERRORS: &str = "a field you can't see needs fixing; ask someone who can see it";

/// `errors` cut to `MAX_ERRORS`, with one more saying the rest are left out, when there
/// are more. Whoever builds them stops once past the cap, so the rest are never made. No
/// path: one could name a field the caller can't read.
pub fn cap_errors(errors: &mut Vec<FieldError>) {
    if errors.len() > MAX_ERRORS {
        errors.truncate(MAX_ERRORS);
        errors.push(error(String::new(), MORE_ERRORS));
    }
}

/// Errors as they're found, keeping only those whose path the caller can see (`visible`).
/// One about a field they can't read is never kept and never counts toward `MAX_ERRORS`,
/// so neither the cap nor where checking stops says how many there are; they all become
/// `HIDDEN_ERRORS`.
pub struct Errors<'v> {
    visible: &'v (dyn Fn(&str) -> bool + Sync),
    /// Whether the value at a path came from the stored document unchanged, rather than
    /// from the write: its links aren't judged against the field's targets again.
    carried: &'v (dyn Fn(&str) -> bool + Sync),
    /// The document validated, which each `admin.condition` reads (D13). Without one,
    /// every field shows.
    doc: Option<&'v Map<String, Value>>,
    /// The lists around what's being checked, outermost first: each one's data path as
    /// conditions name it, without row indices (`items.subs`), and its row's (`items.0.subs.1`).
    lists: Vec<(String, String)>,
    /// Whether what's being checked is inside a field whose condition fails.
    concealed: bool,
    shown: Vec<FieldError>,
    hidden: bool,
    found: usize,
}

/// Anyone sees every error.
fn anyone(_: &str) -> bool {
    true
}

/// Nothing is carried over from a stored document.
fn sent(_: &str) -> bool {
    false
}

impl<'v> Errors<'v> {
    pub fn new(visible: &'v (dyn Fn(&str) -> bool + Sync)) -> Self {
        Self {
            visible,
            carried: &sent,
            doc: None,
            lists: Vec::new(),
            concealed: false,
            shown: Vec::new(),
            hidden: false,
            found: 0,
        }
    }

    /// Errors anyone may see.
    pub fn all() -> Errors<'static> {
        Errors::new(&anyone)
    }

    /// These, where the value at a path for which `carried` holds is the stored one,
    /// unchanged: the fields' targets may have narrowed since its links were written.
    pub fn carrying(self, carried: &'v (dyn Fn(&str) -> bool + Sync)) -> Self {
        Self { carried, ..self }
    }

    /// These, for `doc`, whose fields show only where their conditions hold: `required`
    /// isn't asked of one hidden, as it can't be filled in.
    pub(crate) fn reading(self, doc: &'v Map<String, Value>) -> Self {
        Self {
            doc: Some(doc),
            ..self
        }
    }

    /// Whether the value at `path` is the stored one, carried over unchanged.
    pub(crate) fn carried(&self, path: &str) -> bool {
        (self.carried)(path)
    }

    /// None yet, seen as these are, at the same place in the document.
    pub(crate) fn fresh(&self) -> Errors<'v> {
        Errors {
            doc: self.doc,
            lists: self.lists.clone(),
            concealed: self.concealed,
            ..Errors::new(self.visible).carrying(self.carried)
        }
    }

    /// `check` run inside the row at `row` of the list at the data path `path`.
    pub(crate) fn in_row(&mut self, path: &str, row: String, check: impl FnOnce(&mut Self)) {
        // As conditions name it: the innermost list holding it gives what its row stands for.
        let name = match self.lists.iter().rfind(|(_, r)| {
            path.strip_prefix(r.as_str())
                .is_some_and(|rest| rest.starts_with('.'))
        }) {
            Some((n, r)) => format!("{n}{}", &path[r.len()..]),
            None => path.to_owned(),
        };
        self.lists.push((name, row));
        check(self);
        self.lists.pop();
    }

    /// Whether `f` shows, as the admin's resolver decides (D13, `conditions.ts`): its own
    /// condition and those of the layouts it was in hold, and so did every field around it.
    /// The innermost list whose name prefixes a target is the one meant, read from its row;
    /// otherwise the target is read from the document's top.
    fn shows(&self, f: &Field) -> bool {
        let Some(doc) = self.doc else { return true };
        !self.concealed
            && f.admin.condition.iter().chain(&f.conditions).all(|c| {
                let target = &c.field;
                let path = match self.lists.iter().rfind(|(n, _)| {
                    target
                        .strip_prefix(n.as_str())
                        .is_some_and(|rest| rest.starts_with('.'))
                }) {
                    Some((n, row)) => format!("{row}{}", &target[n.len()..]),
                    None => target.clone(),
                };
                holds(c, value_at(doc, &path))
            })
    }

    pub fn push(&mut self, e: FieldError) {
        self.found += 1;
        self.keep(e);
    }

    fn keep(&mut self, e: FieldError) {
        if !(self.visible)(&e.path) {
            self.hidden = true;
        } else if self.shown.len() <= MAX_ERRORS {
            // One past the cap is enough to say there were more.
            self.shown.push(e);
        }
    }

    /// `other`'s errors, each through `map` first.
    pub(crate) fn absorb(&mut self, other: Errors, map: impl Fn(FieldError) -> FieldError) {
        self.found += other.found;
        self.hidden |= other.hidden;
        for e in other.shown {
            self.keep(map(e));
        }
    }

    /// Whether checking the list at `path` can stop: once past the cap, or once something
    /// in it was found (since `before`) when the caller can't see anything there, as more
    /// would tell them nothing. `hidden` keeps whether they can't, once asked.
    pub(crate) fn full(&self, path: &str, before: usize, hidden: &mut Option<bool>) -> bool {
        self.len() > MAX_ERRORS
            || self.found > before && *hidden.get_or_insert_with(|| !(self.visible)(path))
    }

    /// How many the caller sees so far: what the cap counts.
    pub fn len(&self) -> usize {
        self.shown.len()
    }

    /// Whether none was found, seen or not.
    pub fn is_empty(&self) -> bool {
        self.found == 0
    }

    /// How many were found, seen or not.
    pub(crate) fn found(&self) -> usize {
        self.found
    }

    /// `errors`, an answer already made, collected again: its `HIDDEN_ERRORS` entry stands
    /// for what it left out, so it's told once, at the end, however often this runs.
    pub fn again(&mut self, errors: Vec<FieldError>) {
        for e in errors {
            if e.path.is_empty() && e.message == HIDDEN_ERRORS {
                self.found += 1;
                self.hidden = true;
            } else {
                self.push(e);
            }
        }
    }

    /// The ones the caller sees.
    pub fn iter(&self) -> std::slice::Iter<'_, FieldError> {
        self.shown.iter()
    }

    /// What the caller is told: those they see, capped, then `HIDDEN_ERRORS` if any were
    /// left out.
    pub fn finish(self) -> Vec<FieldError> {
        let mut out = self.shown;
        cap_errors(&mut out);
        if self.hidden {
            out.push(error(String::new(), HIDDEN_ERRORS));
        }
        out
    }
}

impl Extend<FieldError> for Errors<'_> {
    fn extend<I: IntoIterator<Item = FieldError>>(&mut self, iter: I) {
        for e in iter {
            self.push(e);
        }
    }
}

/// Whether `condition` holds of `v`, its target's value. Absent (missing, `null`, an empty
/// list, or rich text with nothing typed, as `required` sees those) equals only `null`.
fn holds(condition: &Condition, v: Option<&Value>) -> bool {
    let absent = match v {
        None | Some(Value::Null) => true,
        Some(Value::Array(items)) => items.is_empty(),
        Some(text @ Value::Object(o)) => {
            o.get("type").and_then(Value::as_str) == Some("doc") && crate::richtext::is_empty(text)
        }
        Some(_) => false,
    };
    let same = |x: &Value| match (x, v) {
        (Value::Null, _) => absent,
        (x, Some(v)) => !absent && same_json(x, v),
        (_, None) => false,
    };
    match &condition.test {
        ConditionTest::Equals(x) => same(x),
        ConditionTest::NotEquals(x) => !same(x),
        ConditionTest::In(xs) => xs.iter().any(same),
        ConditionTest::Exists(exists) => !absent == *exists,
    }
}

/// Whether `a` and `b` are the same JSON as the admin reads it: `1.0` is `1`.
fn same_json(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_json(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| same_json(v, w)))
        }
        _ => a == b,
    }
}

/// The longest slug, in bytes.
const MAX_SLUG: usize = 200;

const DATE: &[BorrowedFormatItem<'_>] = format_description!("[year]-[month]-[day]");

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FieldError {
    /// Dotted path to the bad value, such as `seo.title` or `links.0.url`. Empty means the whole document.
    pub path: String,
    pub message: String,
}

/// How strictly a save is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// A draft: everything is checked except `required`, so half-written work can be saved.
    Draft,
    /// Everything, as for what's published.
    #[default]
    Full,
}

/// Validates a document and returns what should be stored.
///
/// With `existing = None` this is a create, and missing fields get their default.
/// With `existing = Some` this is an update: groups merge key by key, everything else
/// (lists, rows, `json` values) is replaced, and the merged result is validated as a whole.
/// Either way `null` means "no value" at any depth, except inside `json` fields, where it's data.
pub fn validate_document(
    fields: &[Field],
    input: &Value,
    existing: Option<&Map<String, Value>>,
) -> Result<Map<String, Value>, Vec<FieldError>> {
    validate_document_in(Mode::Full, fields, input, existing)
}

/// `validate_document`, as strictly as `mode` asks.
pub fn validate_document_in(
    mode: Mode,
    fields: &[Field],
    input: &Value,
    existing: Option<&Map<String, Value>>,
) -> Result<Map<String, Value>, Vec<FieldError>> {
    check_document(mode, fields, input, existing, &|_, _| true, Spare::Nothing)
}

/// `validate_document_in` for a write, by a caller who sees an error at a path of the
/// document validated only when `visible` says so (`Errors`). Rich text the write carries
/// over from `existing` without sending it keeps links its field no longer allows: they were
/// stored before the field narrowed, and judging them again would refuse every save of the
/// document over something the writer never touched, naming a collection they may not see.
/// What the write sends is judged in full.
pub fn validate_document_as(
    mode: Mode,
    fields: &[Field],
    input: &Value,
    existing: Option<&Map<String, Value>>,
    visible: &(dyn Fn(&str, &Map<String, Value>) -> bool + Sync),
) -> Result<Map<String, Value>, Vec<FieldError>> {
    check_document(mode, fields, input, existing, visible, Spare::Unsent)
}

/// `validate_document_as` for a restore writing `input`, a whole copy taken from stored data
/// (a version, and `kept` for what the caller can't write), over nothing. Rich text keeps
/// links its field no longer allows where it equals `kept`'s at the same path, as a write
/// that doesn't send it would, and wherever the caller can't read it: comparing a text they
/// can't read with the current one would tell a caller who may write it but not read it
/// which version the current text is. Everything else in it is judged as always.
pub fn validate_restore_as(
    mode: Mode,
    fields: &[Field],
    input: &Value,
    kept: &Map<String, Value>,
    visible: &(dyn Fn(&str, &Map<String, Value>) -> bool + Sync),
) -> Result<Map<String, Value>, Vec<FieldError>> {
    let nothing = Map::new();
    check_document(
        mode,
        fields,
        input,
        Some(&nothing),
        visible,
        Spare::Equal(kept),
    )
}

/// Which rich text a validation spares links its field no longer allows.
#[derive(Clone, Copy)]
enum Spare<'a> {
    Nothing,
    /// What the write didn't send: the stored value, carried over unchanged.
    Unsent,
    /// What's equal to this document's value at the same path, or the caller can't read.
    Equal(&'a Map<String, Value>),
}

/// `validate_document_as`, sparing what `spare` says.
fn check_document(
    mode: Mode,
    fields: &[Field],
    input: &Value,
    existing: Option<&Map<String, Value>>,
    visible: &(dyn Fn(&str, &Map<String, Value>) -> bool + Sync),
    spare: Spare,
) -> Result<Map<String, Value>, Vec<FieldError>> {
    let fields: &[Field] = &data_fields(fields);
    let Value::Object(input) = input else {
        return Err(vec![error(String::new(), "expected a JSON object")]);
    };
    let mut doc = existing.cloned().unwrap_or_default();
    merge(fields, &mut doc, input);
    unpopulate(fields, &mut doc);
    if existing.is_none() {
        apply_defaults(fields, &mut doc);
        for f in fields {
            // A source with a read rule (stored before that was refused) makes no slug,
            // which would show its value to everyone reading the slug.
            if let FieldKind::Slug { from: Some(source) } = &f.kind
                && !doc.contains_key(&f.name)
                && !fields
                    .iter()
                    .any(|s| &s.name == source && crate::schema::read_ruled(s))
                && let Some(Value::String(text)) = doc.get(source)
            {
                let mut slug = slugify(text);
                // Cut to what a slug may hold, so a long title doesn't fail on a value
                // the caller never sent.
                let mut end = slug.len().min(MAX_SLUG);
                while !slug.is_char_boundary(end) {
                    end -= 1;
                }
                slug.truncate(end);
                while slug.ends_with('-') {
                    slug.pop();
                }
                if !slug.is_empty() {
                    doc.insert(f.name.clone(), Value::String(slug));
                }
            }
        }
    }
    let sees = |path: &str| visible(path, &doc);
    // A value the write didn't send is the stored one: groups merge key by key, anything
    // else is replaced whole. Asked only of a text holding a link its field doesn't allow.
    let carried = |path: &str| {
        let equal = |to: &Map<String, Value>| {
            value_at(to, path).is_some_and(|v| value_at(&doc, path) == Some(v))
        };
        match spare {
            Spare::Nothing => false,
            Spare::Unsent => value_at(input, path).is_none() && existing.is_some_and(equal),
            Spare::Equal(kept) => equal(kept) || !sees(path),
        }
    };
    let mut errors = Errors::new(&sees).carrying(&carried).reading(&doc);
    check_object(fields, &doc, &[], "", &mut errors, None, mode);
    // Postgres jsonb can't store U+0000, so catch it here as a field error instead of a 500,
    // unless the field's own rules already named it.
    // Each top-level key an error already names, found once, so this stays linear.
    let named: std::collections::HashSet<&str> = errors
        .iter()
        .map(|e| e.path.split('.').next().unwrap_or_default())
        .collect();
    let mut nul = Vec::new();
    for (key, value) in &doc {
        // An unknown key is refused already, listed or counted, so it isn't named again.
        let known = fields.iter().any(|f| f.name == *key);
        if known
            && !named.contains(key.as_str())
            && (key.contains('\0') || nul_at(value, key).is_some())
        {
            nul.push(error(key.clone(), NUL));
        }
    }
    errors.extend(nul);
    if !errors.is_empty() {
        return Err(errors.finish());
    }
    normalize(fields, &mut doc);
    Ok(doc)
}

/// Turns each rich text value in `input` sent as `{"format": "markdown", "value": "…"}`
/// into its JSON form (`richtext::from_markdown`), in place, and returns where each was
/// (`body`, `layout.0.copy`), with its field's kind. Documents they name by slug are still
/// named so. Callers run it before field rules; `validate_document` refuses Markdown left
/// unconverted. The caller sees an error at a path only when `visible` says so (`Errors`).
pub fn markdown_inputs(
    fields: &[Field],
    input: &mut Value,
    visible: &(dyn Fn(&str) -> bool + Sync),
) -> Result<Vec<(String, FieldKind)>, Vec<FieldError>> {
    fn walk(
        fields: &[Field],
        obj: &mut Map<String, Value>,
        prefix: &str,
        done: &mut Vec<(String, FieldKind)>,
        errors: &mut Errors,
    ) {
        for f in fields {
            let Some(value) = obj.get_mut(&f.name) else {
                continue;
            };
            let path = join(prefix, &f.name);
            match (&f.kind, value) {
                (FieldKind::Group { fields }, Value::Object(inner)) => {
                    walk(fields, inner, &path, done, errors)
                }
                (
                    kind @ (FieldKind::Array { .. } | FieldKind::Blocks { .. }),
                    Value::Array(rows),
                ) => {
                    let (before, mut hidden) = (errors.found(), None);
                    for (i, row) in rows.iter_mut().enumerate() {
                        if errors.full(&path, before, &mut hidden) {
                            break;
                        }
                        if let Value::Object(inner) = row {
                            let fields = row_fields(kind, inner);
                            walk(fields, inner, &format!("{path}.{i}"), done, errors);
                        }
                    }
                }
                (FieldKind::RichText { .. }, text @ Value::Object(_))
                    if text.get("format").is_some() =>
                {
                    let src = match text.as_object() {
                        Some(o) if o.len() == 2 && o["format"] == "markdown" => {
                            o.get("value").and_then(Value::as_str)
                        }
                        _ => None,
                    };
                    let Some(src) = src else {
                        errors.push(error(
                            path,
                            "expected {\"format\": \"markdown\", \"value\": \"…\"}",
                        ));
                        continue;
                    };
                    if let Some(doc) =
                        crate::richtext::from_markdown_at(src, &f.kind, &path, errors)
                    {
                        *text = doc;
                        done.push((path, f.kind.clone()));
                    }
                }
                _ => {}
            }
        }
    }
    let (mut done, mut errors) = (Vec::new(), Errors::new(visible));
    if let Value::Object(obj) = input {
        walk(&data_fields(fields), obj, "", &mut done, &mut errors);
    }
    if errors.is_empty() {
        Ok(done)
    } else {
        Err(errors.finish())
    }
}

/// Whether `input` sends rich text as Markdown (or as anything else with a `format`)
/// anywhere `markdown_inputs` looks, so a write without any can skip it.
pub fn has_markdown(fields: &[Field], input: &Value) -> bool {
    fn any(fields: &[Field], obj: &Map<String, Value>) -> bool {
        fields.iter().any(|f| match (&f.kind, obj.get(&f.name)) {
            (FieldKind::Group { fields }, Some(Value::Object(inner))) => any(fields, inner),
            (
                kind @ (FieldKind::Array { .. } | FieldKind::Blocks { .. }),
                Some(Value::Array(rows)),
            ) => rows.iter().any(|row| match row {
                Value::Object(inner) => any(row_fields(kind, inner), inner),
                _ => false,
            }),
            (FieldKind::RichText { .. }, Some(text @ Value::Object(_))) => {
                text.get("format").is_some()
            }
            _ => false,
        })
    }
    input
        .as_object()
        .is_some_and(|obj| any(&data_fields(fields), obj))
}

/// For each of `paths` of `sent` (`body`, `layout.0.copy`), where in `stored` that value was,
/// if it was. Groups are the same place. A block row is the stored row with the same `id`,
/// compared as an ID, and the same block type, wherever it sat. A list row has no ID (a
/// field named `id` in it is just a value), so it's the row at its index while the list keeps
/// its length. Once rows were added or removed, it's the one stored row whose values match
/// it, if no other row sent matches them too, and none otherwise: never a row by index once
/// the counts differ. The values matched are a row's plain fields that `shows` (given a
/// field's path in `sent`) says the writer reads, as validation stores them; texts and
/// nested fields aren't compared. Callers pass what was sent, never the validated document,
/// so every use of it agrees.
pub fn stored_paths(
    fields: &[Field],
    paths: &[&str],
    sent: &Map<String, Value>,
    stored: &Map<String, Value>,
    shows: &dyn Fn(&str) -> bool,
) -> Vec<Option<String>> {
    /// For each list sent, by its path in `sent`, the stored row each of its rows is.
    type Memo = std::collections::HashMap<String, Vec<Option<usize>>>;
    /// For each of `rows`, sent at `sent_at` for a list of `kind`, the row of `held` it is.
    fn match_rows(
        kind: &FieldKind,
        sent_at: &str,
        rows: &[Value],
        held: &[Value],
        shows: &dyn Fn(&str) -> bool,
    ) -> Vec<Option<usize>> {
        use std::collections::HashMap;
        match kind {
            FieldKind::Blocks { .. } => {
                let id = |r: &Value| Uuid::try_parse(r.get("id")?.as_str()?).ok();
                let mut by_id: HashMap<Uuid, usize> = HashMap::new();
                for (j, h) in held.iter().enumerate() {
                    if let Some(u) = id(h) {
                        by_id.entry(u).or_insert(j);
                    }
                }
                rows.iter()
                    .map(|r| {
                        let j = *by_id.get(&id(r)?)?;
                        (held[j].get("blockType") == r.get("blockType")).then_some(j)
                    })
                    .collect()
            }
            _ if rows.len() == held.len() => (0..rows.len()).map(Some).collect(),
            FieldKind::Array { fields, .. } => {
                let plain: Vec<Field> = fields
                    .iter()
                    .filter(|f| {
                        !matches!(
                            f.kind,
                            FieldKind::RichText { .. }
                                | FieldKind::Group { .. }
                                | FieldKind::Array { .. }
                                | FieldKind::Blocks { .. }
                        ) && shows(&format!("{sent_at}.0.{}", f.name))
                    })
                    .cloned()
                    .collect();
                // A row's plain values as they'd be stored, as one string to look up by.
                let key = |row: &Value| -> Option<String> {
                    let row = row.as_object()?;
                    let mut values: Map<String, Value> = plain
                        .iter()
                        .filter_map(|f| {
                            let v = row.get(&f.name).filter(|v| !v.is_null())?;
                            Some((f.name.clone(), v.clone()))
                        })
                        .collect();
                    unpopulate(&plain, &mut values);
                    normalize(&plain, &mut values);
                    values.values_mut().for_each(same_numbers);
                    serde_json::to_string(&values).ok()
                };
                let mut by_key: HashMap<String, Vec<usize>> = HashMap::new();
                for (j, h) in held.iter().enumerate() {
                    if let Some(k) = key(h) {
                        by_key.entry(k).or_default().push(j);
                    }
                }
                let keys: Vec<Option<String>> = rows.iter().map(key).collect();
                let mut sent_with: HashMap<&str, usize> = HashMap::new();
                for k in keys.iter().flatten() {
                    *sent_with.entry(k).or_default() += 1;
                }
                keys.iter()
                    .map(|k| {
                        let k = k.as_deref()?;
                        match (sent_with.get(k), by_key.get(k).map(Vec::as_slice)) {
                            (Some(1), Some([j])) => Some(*j),
                            _ => None,
                        }
                    })
                    .collect()
            }
            _ => vec![None; rows.len()],
        }
    }
    /// Numbers in one form whatever was sent: `1.0` is `1`, as a number field compares them.
    fn same_numbers(v: &mut Value) {
        match v {
            Value::Number(n) => {
                if let Some(f) = n.as_f64() {
                    *v = match f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
                        true => (f as i64).into(),
                        false => f.into(),
                    };
                }
            }
            Value::Array(items) => items.iter_mut().for_each(same_numbers),
            _ => {}
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn walk(
        fields: &[Field],
        keys: &[&str],
        sent: &Map<String, Value>,
        stored: &Map<String, Value>,
        sent_at: &str,
        at: &str,
        shows: &dyn Fn(&str) -> bool,
        memo: &mut Memo,
    ) -> Option<String> {
        let (name, rest) = keys.split_first()?;
        let f = fields.iter().find(|f| f.name == *name)?;
        let (sent_here, here) = (join(sent_at, name), join(at, name));
        let held = stored.get(*name)?;
        let Some((key, rest)) = rest.split_first() else {
            return Some(here);
        };
        match &f.kind {
            FieldKind::Group { fields } => walk(
                fields,
                &keys[1..],
                sent.get(*name)?.as_object()?,
                held.as_object()?,
                &sent_here,
                &here,
                shows,
                memo,
            ),
            kind @ (FieldKind::Array { .. } | FieldKind::Blocks { .. }) => {
                let rows = sent.get(*name)?.as_array()?;
                let held_rows = held.as_array()?;
                let i: usize = key.parse().ok()?;
                let row = rows.get(i)?.as_object()?;
                let j = memo
                    .entry(sent_here.clone())
                    .or_insert_with(|| match_rows(kind, &sent_here, rows, held_rows, shows))
                    .get(i)
                    .copied()
                    .flatten()?;
                walk(
                    row_fields(kind, row),
                    rest,
                    row,
                    held_rows[j].as_object()?,
                    &format!("{sent_here}.{i}"),
                    &format!("{here}.{j}"),
                    shows,
                    memo,
                )
            }
            _ => None,
        }
    }
    let fields = data_fields(fields);
    let mut memo = Memo::new();
    paths
        .iter()
        .map(|path| {
            let keys: Vec<&str> = path.split('.').collect();
            walk(&fields, &keys, sent, stored, "", "", shows, &mut memo)
        })
        .collect()
}

/// The value at `path` (`body`, `rows.0.copy`) in `doc`, if it holds one.
pub fn value_at<'v>(doc: &'v Map<String, Value>, path: &str) -> Option<&'v Value> {
    let mut keys = path.split('.');
    let mut v = doc.get(keys.next()?)?;
    for k in keys {
        v = match (v, k.parse::<usize>()) {
            (Value::Array(rows), Ok(i)) => rows.get(i)?,
            _ => v.get(k)?,
        };
    }
    Some(v)
}

/// The document `validate_document` checks, before defaults: `existing` with `input`
/// written over it. The row indices in its error paths count rows of this.
pub fn merged(
    fields: &[Field],
    input: &Value,
    existing: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let mut doc = existing.cloned().unwrap_or_default();
    if let Value::Object(input) = input {
        merge(&data_fields(fields), &mut doc, input);
    }
    doc
}

/// Writes `input` over `doc`: `null` removes a key, groups merge, anything else replaces.
fn merge(fields: &[Field], doc: &mut Map<String, Value>, input: &Map<String, Value>) {
    for (key, value) in input {
        let field = fields.iter().find(|f| &f.name == key);
        // Computed on read: what a caller sends back from a read isn't stored.
        if field.is_some_and(|f| f.computed) {
            continue;
        }
        match (field.map(|f| &f.kind), value, doc.get_mut(key)) {
            // A key naming no field is reported whatever its value, `null` included.
            (Some(_), Value::Null, _) => {
                doc.remove(key);
            }
            (
                Some(FieldKind::Group { fields }),
                Value::Object(patch),
                Some(Value::Object(current)),
            ) => merge(fields, current, patch),
            _ => {
                let mut value = value.clone();
                if let Some(f) = field {
                    strip_nulls(f, &mut value);
                    // What replaces the stored value whole (rows, or a group the document
                    // didn't have) is new, so it gets its defaults.
                    match (&f.kind, &mut value) {
                        (
                            FieldKind::Array { .. } | FieldKind::Blocks { .. },
                            Value::Array(rows),
                        ) => {
                            for row in rows {
                                if let Value::Object(row) = row {
                                    apply_defaults(row_fields(&f.kind, row), row);
                                }
                            }
                        }
                        // Including fields the caller may not update: a group that wasn't
                        // stored never held them, so its defaults overwrite nothing.
                        (FieldKind::Group { fields }, Value::Object(group)) => {
                            apply_defaults(fields, group)
                        }
                        (FieldKind::RichText { .. }, text) => block_defaults(&f.kind, text),
                        _ => {}
                    }
                }
                doc.insert(key.clone(), value);
            }
        }
    }
}

/// Drops `null` keys inside groups and array rows. A `json` field's nulls are its own data.
fn strip_nulls(f: &Field, value: &mut Value) {
    match (&f.kind, value) {
        (FieldKind::Group { fields }, Value::Object(obj)) => strip_object(fields, obj),
        (kind @ (FieldKind::Array { .. } | FieldKind::Blocks { .. }), Value::Array(rows)) => {
            for row in rows {
                if let Value::Object(obj) = row {
                    strip_object(row_fields(kind, obj), obj);
                }
            }
        }
        (kind @ FieldKind::RichText { .. }, text) => nodes_mut(kind, text, &mut |fields, attrs| {
            if let Some(Value::Object(obj)) = attrs.get_mut("fields") {
                strip_object(fields, obj);
            }
        }),
        _ => {}
    }
}

/// The fields of the block type a rich text block node's `attrs` name; none when unknown.
pub(crate) fn node_fields<'a>(kind: &'a FieldKind, attrs: &Map<String, Value>) -> &'a [Field] {
    attrs
        .get("blockType")
        .and_then(Value::as_str)
        .and_then(|slug| kind.block(slug))
        .map_or(&[], |b| &b.fields)
}

/// The fields an upload node's `attrs` carry, by the collection they name; none when the
/// field holds no files from it.
pub(crate) fn upload_fields<'a>(kind: &'a FieldKind, attrs: &Map<String, Value>) -> &'a [Field] {
    attrs
        .get("relationTo")
        .and_then(Value::as_str)
        .and_then(|c| kind.upload_node(c))
        .map_or(&[], |n| &n.fields)
}

/// Calls `f` on the `attrs` of every block and upload node in rich text `text` of `kind`,
/// with the fields its block type or collection gives its `fields`.
pub(crate) fn nodes_mut<'k>(
    kind: &'k FieldKind,
    text: &mut Value,
    f: &mut impl FnMut(&'k [Field], &mut Map<String, Value>),
) {
    crate::richtext::each_item_mut(text, &mut |_, item| match item {
        crate::richtext::ItemMut::Block(attrs) => f(node_fields(kind, attrs), attrs),
        crate::richtext::ItemMut::Upload(attrs) => f(upload_fields(kind, attrs), attrs),
        crate::richtext::ItemMut::Link(_) => {}
    })
}

/// Fills defaults into the fields of every block and upload node in rich text `text`.
pub(crate) fn block_defaults(kind: &FieldKind, text: &mut Value) {
    nodes_mut(
        kind,
        text,
        &mut |fields, attrs| match attrs.get_mut("fields") {
            Some(Value::Object(obj)) => apply_defaults(fields, obj),
            None => {
                let filled = defaults(fields);
                if !filled.is_empty() {
                    attrs.insert("fields".into(), Value::Object(filled));
                }
            }
            Some(_) => {}
        },
    )
}

fn strip_object(fields: &[Field], obj: &mut Map<String, Value>) {
    obj.retain(|k, v| !v.is_null() && !fields.iter().any(|f| f.computed && &f.name == k));
    for f in fields {
        if let Some(v) = obj.get_mut(&f.name) {
            strip_nulls(f, v);
        }
    }
}

/// Fills missing values that have a default, inside groups and array rows too. A missing
/// group is created when something inside it has a default.
pub(crate) fn apply_defaults(fields: &[Field], obj: &mut Map<String, Value>) {
    for f in fields {
        match (&f.kind, obj.get_mut(&f.name)) {
            (FieldKind::Group { fields }, None) if f.default.is_some() => {
                let mut group = f.default.clone().unwrap_or_default();
                if let Value::Object(inner) = &mut group {
                    apply_defaults(fields, inner);
                }
                obj.insert(f.name.clone(), group);
            }
            // `$user.id` is filled by the server on create (`fill_caller`), never as is.
            (_, None) if f.default.is_some() && !f.defaults_to_caller() => {
                obj.insert(f.name.clone(), f.default.clone().unwrap_or_default());
            }
            (FieldKind::Group { fields }, None) => {
                let inner = defaults(fields);
                if !inner.is_empty() {
                    obj.insert(f.name.clone(), Value::Object(inner));
                }
            }
            (FieldKind::Group { fields }, Some(Value::Object(inner))) => {
                apply_defaults(fields, inner)
            }
            (
                kind @ (FieldKind::Array { .. } | FieldKind::Blocks { .. }),
                Some(Value::Array(rows)),
            ) => {
                for row in rows {
                    if let Value::Object(row) = row {
                        apply_defaults(row_fields(kind, row), row);
                    }
                }
            }
            (kind @ FieldKind::RichText { .. }, Some(text)) => block_defaults(kind, text),
            _ => {}
        }
    }
}

/// Fills each field whose default is `$user.id` that a create's `input` doesn't send with
/// `user`, whoever creates the document. With nobody signed in they stay empty.
pub fn fill_caller(fields: &[Field], input: &mut Value, user: Option<Uuid>) {
    let (Value::Object(obj), Some(user)) = (input, user) else {
        return;
    };
    for f in data_fields(fields)
        .iter()
        .filter(|f| f.defaults_to_caller())
    {
        // A `null` sent by someone allowed to write the field means nobody, and stays so.
        if !obj.contains_key(&f.name) {
            obj.insert(f.name.clone(), Value::String(user.to_string()));
        }
    }
}

/// What a new document holds before anyone types anything: every default, nested ones included.
pub fn defaults(fields: &[Field]) -> Map<String, Value> {
    let mut out = Map::new();
    apply_defaults(&data_fields(fields), &mut out);
    out
}

pub(crate) const NUL: &str = "must not contain the NUL character";

/// The path of the first value under `v`, at `path`, whose string or key holds U+0000.
pub(crate) fn nul_at(v: &Value, path: &str) -> Option<String> {
    /// The keys down to it, innermost first: built only once one is found.
    fn keys(v: &Value) -> Option<Vec<String>> {
        let inside = |k: String, x: &Value| {
            keys(x).map(|mut ks| {
                ks.push(k);
                ks
            })
        };
        match v {
            Value::String(s) => s.contains('\0').then(Vec::new),
            Value::Array(items) => items
                .iter()
                .enumerate()
                .find_map(|(i, x)| inside(i.to_string(), x)),
            Value::Object(obj) => obj.iter().find_map(|(k, x)| match k.contains('\0') {
                true => Some(Vec::new()),
                false => inside(k.clone(), x),
            }),
            _ => None,
        }
    }
    let ks = keys(v)?;
    Some(ks.iter().rev().fold(path.to_owned(), |p, k| join(&p, k)))
}

/// Stores date-times in UTC and relationship IDs in canonical form, whatever the client sent.
fn normalize(fields: &[Field], obj: &mut Map<String, Value>) {
    for f in fields {
        let Some(value) = obj.get_mut(&f.name) else {
            continue;
        };
        match (&f.kind, value) {
            (FieldKind::Date { date_only: false }, Value::String(s)) => {
                if let Some(utc) = normalize_date_time(s) {
                    *s = utc;
                }
            }
            (kind, Value::Array(links)) if kind.link().is_some_and(|l| l.has_many) => {
                links.iter_mut().for_each(canonical_link);
            }
            (kind, link) if kind.link().is_some_and(|l| !l.has_many) => canonical_link(link),
            (FieldKind::Group { fields }, Value::Object(inner)) => normalize(fields, inner),
            (FieldKind::Array { fields, .. }, Value::Array(rows)) => {
                for row in rows {
                    if let Value::Object(inner) = row {
                        normalize(fields, inner);
                    }
                }
            }
            // A block row keeps the id it was sent with, so editors can tell rows apart
            // across saves; a new row gets one.
            (kind @ FieldKind::Blocks { .. }, Value::Array(rows)) => {
                for row in rows {
                    if let Value::Object(inner) = row {
                        normalize(row_fields(kind, inner), inner);
                        keep_or_give_id(inner);
                    }
                }
            }
            // Block nodes get IDs as block rows do; links are stored in canonical form.
            (kind @ FieldKind::RichText { .. }, text) => {
                crate::richtext::lower_schemes(text);
                crate::richtext::each_item_mut(text, &mut |_, item| match item {
                    crate::richtext::ItemMut::Link(link) => canonical_link(link),
                    crate::richtext::ItemMut::Block(attrs) => {
                        let fields = node_fields(kind, attrs);
                        if let Some(Value::Object(obj)) = attrs.get_mut("fields") {
                            normalize(fields, obj);
                        }
                        keep_or_give_id(attrs);
                    }
                    crate::richtext::ItemMut::Upload(attrs) => {
                        let fields = upload_fields(kind, attrs);
                        if let Some(Value::Object(obj)) = attrs.get_mut("fields") {
                            normalize(fields, obj);
                        }
                        if let Some(Value::String(id)) = attrs.get_mut("value") {
                            canonical_id(id);
                        }
                    }
                })
            }
            _ => {}
        }
    }
}

/// Canonicalises the `id` of a block row or node, or gives it a new one.
fn keep_or_give_id(obj: &mut Map<String, Value>) {
    match obj.get_mut("id") {
        Some(Value::String(id)) => canonical_id(id),
        _ => {
            obj.insert("id".into(), Uuid::now_v7().to_string().into());
        }
    }
}

/// Gives every block row and rich text block node in `input` sent without an `id` the `id`
/// of the one at the same position in the same list of `stored`, at any depth, so a list
/// sent back unchanged without its ids reads as unchanged. Position is all that counts: a
/// block inserted first takes the old first block's id. A sent `id` is kept; a row past
/// the stored list gets none here, and validation gives it a new one.
pub fn adopt_ids(fields: &[Field], input: &mut Map<String, Value>, stored: &Map<String, Value>) {
    use std::collections::HashSet;
    /// An `id` as validation compares them: a UUID, whatever its case.
    fn uuid(obj: &Map<String, Value>) -> Option<Uuid> {
        Uuid::try_parse(obj.get("id")?.as_str()?).ok()
    }
    /// `sent`: the ids the client sent in the list, which an adopted one must not repeat,
    /// or validation would find it used twice.
    fn adopt(obj: &mut Map<String, Value>, old: &Map<String, Value>, sent: &HashSet<Uuid>) {
        // Only an absent `id`: one sent, even null, stays for validation to judge, so a
        // body is valid or not whether or not ids are adopted.
        if !obj.contains_key("id")
            && let Some(id @ Value::String(_)) = old.get("id")
            && uuid(old).is_none_or(|u| !sent.contains(&u))
        {
            obj.insert("id".into(), id.clone());
        }
    }
    /// Every block node ID `text` sends, in the texts inside its block nodes too:
    /// validation finds one used twice anywhere among them (`richtext::Budget`).
    fn node_ids(kind: &FieldKind, text: &Value, out: &mut HashSet<Uuid>) {
        fn within(fields: &[Field], obj: &Map<String, Value>, out: &mut HashSet<Uuid>) {
            for f in fields {
                match (&f.kind, obj.get(&f.name)) {
                    (FieldKind::Group { fields }, Some(Value::Object(inner))) => {
                        within(fields, inner, out)
                    }
                    (
                        kind @ (FieldKind::Array { .. } | FieldKind::Blocks { .. }),
                        Some(Value::Array(rows)),
                    ) => {
                        for row in rows.iter().filter_map(Value::as_object) {
                            within(row_fields(kind, row), row, out);
                        }
                    }
                    (kind @ FieldKind::RichText { .. }, Some(text)) => node_ids(kind, text, out),
                    _ => {}
                }
            }
        }
        for (_, item) in crate::richtext::items(text) {
            if let crate::richtext::Item::Block(attrs) = item {
                out.extend(uuid(attrs));
                if let Some(Value::Object(inner)) = attrs.get("fields") {
                    within(node_fields(kind, attrs), inner, out);
                }
            }
        }
    }
    /// `in_text`: the block node IDs sent in the rich text this sits inside, if any.
    fn walk(
        fields: &[Field],
        input: &mut Map<String, Value>,
        stored: &Map<String, Value>,
        in_text: Option<&HashSet<Uuid>>,
    ) {
        for f in fields {
            let (Some(value), Some(old)) = (input.get_mut(&f.name), stored.get(&f.name)) else {
                continue;
            };
            match (&f.kind, value, old) {
                (FieldKind::Group { fields }, Value::Object(inner), Value::Object(old)) => {
                    walk(fields, inner, old, in_text)
                }
                // An array row has no id of its own: an `id` in it is a field the schema
                // names, which a row sent without it clears.
                (FieldKind::Array { fields, .. }, Value::Array(rows), Value::Array(olds)) => {
                    for (row, old) in rows.iter_mut().zip(olds) {
                        if let (Value::Object(row), Value::Object(old)) = (row, old) {
                            walk(fields, row, old, in_text);
                        }
                    }
                }
                (kind @ FieldKind::Blocks { .. }, Value::Array(rows), Value::Array(olds)) => {
                    let sent: HashSet<Uuid> = rows
                        .iter()
                        .filter_map(Value::as_object)
                        .filter_map(uuid)
                        .collect();
                    for (row, old) in rows.iter_mut().zip(olds) {
                        if let (Value::Object(row), Value::Object(old)) = (row, old) {
                            adopt(row, old, &sent);
                            walk(row_fields(kind, row), row, old, in_text);
                        }
                    }
                }
                (kind @ FieldKind::RichText { .. }, text, old) => {
                    let mut olds = crate::richtext::items(old).into_iter().filter_map(
                        |(_, item)| match item {
                            crate::richtext::Item::Block(attrs) => Some(attrs),
                            _ => None,
                        },
                    );
                    // A text inside a block node shares its IDs with the text holding it.
                    let own;
                    let sent = match in_text {
                        Some(sent) => sent,
                        None => {
                            let mut ids = HashSet::new();
                            node_ids(kind, text, &mut ids);
                            own = ids;
                            &own
                        }
                    };
                    crate::richtext::each_item_mut(text, &mut |_, item| {
                        if let crate::richtext::ItemMut::Block(attrs) = item
                            && let Some(old) = olds.next()
                        {
                            adopt(attrs, old, sent);
                            let fields = node_fields(kind, attrs);
                            if let (Some(Value::Object(inner)), Some(Value::Object(old))) =
                                (attrs.get_mut("fields"), old.get("fields"))
                            {
                                walk(fields, inner, old, Some(sent));
                            }
                        }
                    })
                }
                _ => {}
            }
        }
    }
    walk(&data_fields(fields), input, stored, None)
}

/// The fields a list row holds: an array's, or those of the block type the row names.
/// Nothing for a row whose block type is unknown, which validation reports.
pub(crate) fn row_fields<'a>(kind: &'a FieldKind, row: &Map<String, Value>) -> &'a [Field] {
    match kind {
        FieldKind::Array { fields, .. } => fields,
        FieldKind::Blocks { .. } => row
            .get("blockType")
            .and_then(Value::as_str)
            .and_then(|slug| kind.block(slug))
            .map_or(&[], |b| &b.fields),
        _ => &[],
    }
}

/// `own` are keys the object carries besides its fields, such as a block row's `id`.
/// `within`: the limits used so far by the rich text whose block node this is in.
pub(crate) fn check_object(
    fields: &[Field],
    obj: &Map<String, Value>,
    own: &[&str],
    prefix: &str,
    errors: &mut Errors,
    mut within: Option<&mut crate::richtext::Budget>,
    mode: Mode,
) {
    let mut unknown = obj
        .keys()
        .filter(|key| !fields.iter().any(|f| &f.name == *key) && !own.contains(&key.as_str()));
    for key in unknown.by_ref().take(MAX_UNKNOWN) {
        errors.push(error(join(prefix, key), "unknown field"));
    }
    if let Some(key) = unknown.next() {
        let more = unknown.count();
        errors.push(error(
            join(prefix, key),
            &format!("unknown field, and {more} more not listed"),
        ));
    }
    for f in fields {
        let path = join(prefix, &f.name);
        if let FieldKind::Join { collection, on, .. } = &f.kind {
            if obj.contains_key(&f.name) {
                errors.push(error(
                    path,
                    &format!("is filled from {collection}.{on}; it can't be set"),
                ));
            }
            continue;
        }
        if let Some(source) = &f.virtual_path {
            if obj.contains_key(&f.name) {
                errors.push(error(
                    path,
                    &format!("is read from {source}; set that instead"),
                ));
            }
            continue;
        }
        // A field a condition hides can't be filled in, so it isn't required; what it holds
        // is still checked.
        let shows = errors.shows(f);
        let required = f.required && mode == Mode::Full && shows;
        let concealed = std::mem::replace(&mut errors.concealed, !shows);
        match obj.get(&f.name) {
            None | Some(Value::Null) if required => errors.push(error(path, "is required")),
            // A group left out holds nothing, and its required fields are still asked for.
            None | Some(Value::Null)
                if mode == Mode::Full && matches!(f.kind, FieldKind::Group { .. }) =>
            {
                let empty = Value::Object(Map::new());
                check_value(f, &empty, &path, errors, within.as_deref_mut(), mode)
            }
            None | Some(Value::Null) => {}
            // Only a well-formed document can be told it's empty.
            Some(text) if required && matches!(f.kind, FieldKind::RichText { .. }) => {
                let before = errors.found();
                check_value(f, text, &path, errors, within.as_deref_mut(), mode);
                if errors.found() == before && crate::richtext::is_empty(text) {
                    errors.push(error(path, "is required"))
                }
            }
            Some(Value::String(s)) if required && s.trim().is_empty() => {
                errors.push(error(path, "is required"))
            }
            Some(Value::Array(items)) if required && items.is_empty() && is_list(&f.kind) => {
                errors.push(error(path, "is required"))
            }
            Some(v) => check_value(f, v, &path, errors, within.as_deref_mut(), mode),
        }
        errors.concealed = concealed;
    }
}

/// Fields whose value is a list, where an empty list means nothing was chosen.
fn is_list(kind: &FieldKind) -> bool {
    matches!(
        kind,
        FieldKind::Text { has_many: true, .. }
            | FieldKind::Number { has_many: true, .. }
            | FieldKind::Relationship { has_many: true, .. }
            | FieldKind::Upload { has_many: true, .. }
            | FieldKind::Select { multiple: true, .. }
            | FieldKind::Array { .. }
            | FieldKind::Blocks { .. }
    )
}

/// `within`: as `check_object` takes it.
pub(crate) fn check_value(
    f: &Field,
    v: &Value,
    path: &str,
    errors: &mut Errors,
    mut within: Option<&mut crate::richtext::Budget>,
    mode: Mode,
) {
    match (&f.kind, v) {
        (
            FieldKind::Text {
                has_many: true,
                min_rows,
                max_rows,
                ..
            }
            | FieldKind::Number {
                has_many: true,
                min_rows,
                max_rows,
                ..
            },
            value,
        ) => {
            let Value::Array(items) = value else {
                errors.push(error(path.into(), "expected a list"));
                return;
            };
            check_row_count(items.len(), *min_rows, *max_rows, path, errors);
            // `scalar_error` ignores `has_many`, so it checks one element.
            let (before, mut hidden) = (errors.found(), None);
            for (i, item) in items.iter().enumerate() {
                if errors.full(path, before, &mut hidden) {
                    break;
                }
                if let Some(message) = scalar_error(&f.kind, item) {
                    errors.push(error(format!("{path}.{i}"), &message));
                }
            }
        }
        (
            FieldKind::Relationship {
                has_many: true,
                min_rows,
                max_rows,
                ..
            }
            | FieldKind::Upload {
                has_many: true,
                min_rows,
                max_rows,
                ..
            },
            Value::Array(items),
        ) => {
            check_row_count(items.len(), *min_rows, *max_rows, path, errors);
            if let Some(message) = scalar_error(&f.kind, v) {
                errors.push(error(path.into(), &message));
            }
        }
        (FieldKind::Group { fields }, Value::Object(obj)) => {
            check_object(fields, obj, &[], path, errors, within, mode)
        }
        (
            FieldKind::Array {
                fields,
                min_rows,
                max_rows,
            },
            Value::Array(rows),
        ) => {
            check_row_count(rows.len(), *min_rows, *max_rows, path, errors);
            let (before, mut hidden) = (errors.found(), None);
            for (i, row) in rows.iter().enumerate() {
                if errors.full(path, before, &mut hidden) {
                    break;
                }
                let row_path = format!("{path}.{i}");
                match row {
                    Value::Object(obj) => errors.in_row(path, row_path.clone(), |errors| {
                        check_object(
                            fields,
                            obj,
                            &[],
                            &row_path,
                            errors,
                            within.as_deref_mut(),
                            mode,
                        )
                    }),
                    _ => errors.push(error(row_path, "expected an object")),
                }
            }
        }
        (
            FieldKind::Blocks {
                blocks,
                min_rows,
                max_rows,
            },
            Value::Array(rows),
        ) => {
            let limit = |n: &Option<u32>| n.map(|n| n as usize);
            check_row_count(rows.len(), limit(min_rows), limit(max_rows), path, errors);
            let mut seen = std::collections::HashSet::new();
            // The first row of an unknown type lists the types; the rest point to it.
            let mut listed: Option<String> = None;
            let (before, mut hidden) = (errors.found(), None);
            for (i, row) in rows.iter().enumerate() {
                if errors.full(path, before, &mut hidden) {
                    break;
                }
                let row_path = format!("{path}.{i}");
                let Value::Object(obj) = row else {
                    errors.push(error(row_path, "expected an object"));
                    continue;
                };
                match obj.get("id").map(|id| id.as_str().map(Uuid::try_parse)) {
                    None => {}
                    Some(Some(Ok(id))) => {
                        // Compared as UUIDs, so the same ID in another case still counts.
                        if !seen.insert(id) {
                            errors
                                .push(error(format!("{row_path}.id"), "this row ID is used twice"));
                        }
                    }
                    Some(_) => errors.push(error(format!("{row_path}.id"), "expected a row ID")),
                }
                let block = match obj.get("blockType") {
                    None | Some(Value::Null) => {
                        errors.push(error(format!("{row_path}.blockType"), "is required"));
                        continue;
                    }
                    Some(t) => match t.as_str().and_then(|slug| f.kind.block(slug)) {
                        Some(block) => block,
                        None => {
                            let message = match &listed {
                                Some(first) => {
                                    format!("expected one of the types listed for {first}")
                                }
                                None => {
                                    let slugs: Vec<&str> = blocks
                                        .iter()
                                        .filter_map(BlockSource::def)
                                        .map(|b| b.slug.as_str())
                                        .collect();
                                    listed = Some(row_path.clone());
                                    format!("expected one of: {}", slugs.join(", "))
                                }
                            };
                            errors.push(error(format!("{row_path}.blockType"), &message));
                            continue;
                        }
                    },
                };
                errors.in_row(path, row_path.clone(), |errors| {
                    check_object(
                        &block.fields,
                        obj,
                        BLOCK_ROW_KEYS,
                        &row_path,
                        errors,
                        within.as_deref_mut(),
                        mode,
                    )
                });
            }
        }
        // Converted by the API before field rules see it, never here (W1-R26).
        (FieldKind::RichText { .. }, text) if text.get("format").is_some() => {
            errors.push(error(
                path.into(),
                "Markdown must be converted before validation",
            ));
        }
        (FieldKind::RichText { .. }, text) => match within {
            Some(budget) => crate::richtext::validate_within(text, &f.kind, path, budget, errors),
            None => crate::richtext::validate_within(
                text,
                &f.kind,
                path,
                &mut crate::richtext::Budget::new(mode, path),
                errors,
            ),
        },
        _ => {
            if let Some(message) = scalar_error(&f.kind, v) {
                errors.push(error(path.into(), &message));
            }
        }
    }
}

fn link_error(relation_to: &RelationTo, has_many: bool, v: &Value) -> Option<String> {
    match (relation_to, has_many) {
        (RelationTo::One(_), false) => {
            (!v.as_str().is_some_and(is_uuid)).then(|| "expected a document ID".into())
        }
        (RelationTo::One(_), true) => {
            let ok = v
                .as_array()
                .is_some_and(|ids| ids.iter().all(|x| x.as_str().is_some_and(is_uuid)));
            (!ok).then(|| "expected a list of document IDs".into())
        }
        (_, false) => (!is_link(v, relation_to)).then(|| {
            format!(
                "expected a link like {{\"relationTo\": \"<collection>\", \"value\": \"<document ID>\"}} to one of: {relation_to}"
            )
        }),
        (_, true) => {
            let ok = v
                .as_array()
                .is_some_and(|links| links.iter().all(|l| is_link(l, relation_to)));
            (!ok).then(|| {
                format!(
                    "expected a list of links like {{\"relationTo\": \"<collection>\", \"value\": \"<document ID>\"}} to: {relation_to}"
                )
            })
        }
    }
}

fn scalar_error(kind: &FieldKind, v: &Value) -> Option<String> {
    match kind {
        FieldKind::Text {
            min_length,
            max_length,
            ..
        } => text_error(v, *min_length, *max_length),
        FieldKind::Textarea {
            min_length,
            max_length,
        } => text_error(v, *min_length, *max_length),
        FieldKind::Code { .. } => text_error(v, None, None),
        FieldKind::Point => {
            let ok = v.as_array().is_some_and(|xy| {
                matches!(xy.as_slice(), [x, y]
                    if x.as_f64().is_some_and(|lng| (-180.0..=180.0).contains(&lng))
                    && y.as_f64().is_some_and(|lat| (-90.0..=90.0).contains(&lat)))
            });
            (!ok).then(|| "expected [longitude, latitude], like [-0.1276, 51.5072]".into())
        }
        FieldKind::Number {
            min, max, integer, ..
        } => {
            let Some(n) = v.as_f64() else {
                return Some("expected a number".into());
            };
            if *integer && n.fract() != 0.0 {
                return Some("expected a whole number".into());
            }
            if let Some(min) = min
                && n < *min
            {
                return Some(format!("must be at least {min}"));
            }
            if let Some(max) = max
                && n > *max
            {
                return Some(format!("must be at most {max}"));
            }
            None
        }
        FieldKind::Boolean => (!v.is_boolean()).then(|| "expected true or false".into()),
        FieldKind::Date { date_only: true } => {
            let ok = v.as_str().is_some_and(is_date);
            (!ok).then(|| "expected a date like 2026-10-12".into())
        }
        FieldKind::Date { date_only: false } => {
            let ok = v.as_str().is_some_and(|s| normalize_date_time(s).is_some());
            (!ok).then(|| "expected a date-time like 2026-10-12T09:30:00Z".into())
        }
        FieldKind::Email => {
            (!v.as_str().is_some_and(is_email)).then(|| "expected an email address".into())
        }
        FieldKind::Url => {
            (!v.as_str().is_some_and(is_web_url)).then(|| "expected an http or https URL".into())
        }
        FieldKind::Radio { .. } | FieldKind::Select { .. } => option_error(kind, v),
        FieldKind::Slug { .. } => (!v.as_str().is_some_and(is_slug)).then(|| {
            "expected lowercase letters, digits and single hyphens, like my-first-post".into()
        }),
        FieldKind::Relationship { .. } | FieldKind::Upload { .. } => {
            let Link {
                relation_to,
                has_many,
                ..
            } = kind.link().expect("a link");
            link_error(relation_to, has_many, v)
        }
        FieldKind::Json => None,
        // Never reached: `check_value` hands rich text to `richtext::validate`.
        FieldKind::RichText { .. } => None,
        // Never reached: `check_object` refuses a join value before this.
        FieldKind::Join { .. } => None,
        // Never reached: validation only sees the data shape, where layout has dissolved.
        FieldKind::Row { .. } | FieldKind::Collapsible { .. } | FieldKind::Tabs { .. } => None,
        FieldKind::Group { .. } => Some("expected an object".into()),
        FieldKind::Array { .. } | FieldKind::Blocks { .. } => Some("expected a list".into()),
    }
}

/// Why `v` isn't a value a select or radio field of `kind` takes, in the words a write
/// gets back: `None` when it is, or `kind` is neither. A null is checked by the caller,
/// as is a required field's blank. Content push checks its files with it before any
/// request, so the two can't drift.
pub fn option_error(kind: &FieldKind, v: &Value) -> Option<String> {
    let (options, multiple) = match kind {
        FieldKind::Radio { options } => (options, false),
        FieldKind::Select { options, multiple } => (options, *multiple),
        _ => return None,
    };
    let allowed = |x: &Value| {
        x.as_str()
            .is_some_and(|s| options.iter().any(|o| o.value() == s))
    };
    let list = values_list(options);
    match multiple {
        true => {
            let ok = v.as_array().is_some_and(|xs| xs.iter().all(allowed));
            (!ok).then(|| format!("expected a list of: {list}"))
        }
        false => (!allowed(v)).then(|| format!("expected one of: {list}")),
    }
}

fn values_list(options: &[SelectOption]) -> String {
    options
        .iter()
        .map(SelectOption::value)
        .collect::<Vec<_>>()
        .join(", ")
}

fn text_error(v: &Value, min: Option<usize>, max: Option<usize>) -> Option<String> {
    let Value::String(s) = v else {
        return Some("expected text".into());
    };
    // Characters, not bytes: "café" is 4 long.
    let len = s.chars().count();
    if let Some(min) = min
        && len < min
    {
        return Some(format!("must be at least {min} characters"));
    }
    if let Some(max) = max
        && len > max
    {
        return Some(format!("must be at most {max} characters"));
    }
    None
}

/// A plausible email address: one `@`, a dotted domain, at most 254 bytes overall
/// and 64 bytes in the local part, no consecutive, leading or trailing dots in
/// either part, and no spaces or characters that can disguise it or break out
/// of where it's shown: control characters, format characters such as bidirectional
/// overrides and a zero-width space, fillers that show as nothing, `<`, `>` and `"`.
pub fn is_email(s: &str) -> bool {
    let Some((local, domain)) = s.rsplit_once('@') else {
        return false;
    };
    let unsafe_char = |c: char| {
        c.is_whitespace()
            || c.is_control()
            || matches!(
                c,
                // Every format character (General_Category=Cf, Unicode 16.0
                // DerivedGeneralCategory.txt), tag characters among them.
                '\u{ad}'
                    | '\u{600}'..='\u{605}'
                    | '\u{61c}'
                    | '\u{6dd}'
                    | '\u{70f}'
                    | '\u{890}'..='\u{891}'
                    | '\u{8e2}'
                    | '\u{180e}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2060}'..='\u{2064}'
                    | '\u{2066}'..='\u{206f}'
                    | '\u{feff}'
                    | '\u{fff9}'..='\u{fffb}'
                    | '\u{110bd}'
                    | '\u{110cd}'
                    | '\u{13430}'..='\u{1343f}'
                    | '\u{1bca0}'..='\u{1bca3}'
                    | '\u{1d173}'..='\u{1d17a}'
                    | '\u{e0000}'..='\u{e007f}'
                    // Letters and marks that show as nothing: the combining grapheme
                    // joiner, Hangul and Khitan fillers, Khmer inherent vowels, Mongolian
                    // and other variation selectors, and the blank Braille pattern.
                    | '\u{34f}'
                    | '\u{115f}'..='\u{1160}'
                    | '\u{17b4}'..='\u{17b5}'
                    | '\u{180b}'..='\u{180f}'
                    | '\u{2800}'
                    | '\u{3164}'
                    | '\u{fe00}'..='\u{fe0f}'
                    | '\u{ffa0}'
                    | '\u{16fe4}'
                    | '\u{e0100}'..='\u{e01ef}'
                    | '<'
                    | '>'
                    | '"'
            )
    };
    s.len() <= 254
        && !local.is_empty()
        && local.len() <= 64
        && !local.contains('@')
        && !local.contains("..")
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !s.chars().any(unsafe_char)
        && domain.contains('.')
        && !domain.contains("..")
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

const DATE_TIME_UTC: &[BorrowedFormatItem<'_>] =
    format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z");

/// Parses an RFC 3339 date-time and returns it in UTC with exactly three fractional digits,
/// so stored values sort correctly as text.
/// Years outside 0–9999 are rejected: they'd break fixed-width text ordering.
pub fn normalize_date_time(s: &str) -> Option<String> {
    utc_date_time(s)?.format(DATE_TIME_UTC).ok()
}

/// Parses an RFC 3339 date-time for `createdAt` or `updatedAt`, which Postgres keeps to the
/// microsecond: anything finer is dropped, since the column can't hold it.
pub(crate) fn normalize_timestamp(s: &str) -> Option<String> {
    let utc = utc_date_time(s)?;
    utc.replace_nanosecond(utc.nanosecond() / 1_000 * 1_000)
        .ok()?
        .format(&Rfc3339)
        .ok()
}

fn utc_date_time(s: &str) -> Option<time::OffsetDateTime> {
    let utc = time::OffsetDateTime::parse(s, &Rfc3339)
        .ok()?
        .checked_to_offset(time::UtcOffset::UTC)?;
    (0..=9999).contains(&utc.year()).then_some(utc)
}

pub(crate) fn is_date(s: &str) -> bool {
    time::Date::parse(s, DATE).is_ok()
}

/// Turns "Hello, World! Café" into "hello-world-café".
pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// `s` is a slug: `slugify(s) == s`, not empty, at most 200 bytes.
pub fn is_slug(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_SLUG && slugify(s) == s
}

fn is_uuid(s: &str) -> bool {
    Uuid::try_parse(s).is_ok()
}

fn canonical_id(s: &mut String) {
    if let Ok(id) = Uuid::try_parse(s) {
        *s = id.to_string();
    }
}

fn is_web_url(s: &str) -> bool {
    url::Url::parse(s).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host().is_some())
}

fn check_row_count(
    len: usize,
    min: Option<usize>,
    max: Option<usize>,
    path: &str,
    errors: &mut Errors,
) {
    if let Some(min) = min
        && len < min
    {
        errors.push(error(
            path.into(),
            &format!("must have at least {}", row_count(min)),
        ));
    }
    if let Some(max) = max
        && len > max
    {
        errors.push(error(
            path.into(),
            &format!("must have at most {}", row_count(max)),
        ));
    }
}

fn row_count(n: usize) -> String {
    format!("{n} row{}", if n == 1 { "" } else { "s" })
}

fn join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

fn error(path: String, message: &str) -> FieldError {
    FieldError {
        path,
        message: message.into(),
    }
}

/// A link from a document to another document.
#[derive(Debug, Clone, PartialEq)]
pub struct RelationRef {
    /// Where the ID sits in the document: `author`, `related.1`, `links.0.author`.
    pub path: String,
    /// Where validation names the ID, for errors about it: `path`, but through rich text's
    /// nodes (`body.content.0.content.1.marks.0.attrs.doc.value`) where `path` counts
    /// references (`body.0`).
    pub at: String,
    /// The link's schema position, built from the schema rather than the data: list
    /// indexes become `[]` (`rows.[].x.a`), a block row's index its `blockType`
    /// (`layout.gallery.file`), and rich text's link nodes share their field's name. No
    /// value a document holds can make two positions share one name.
    pub field: String,
    pub relation_to: String,
    pub id: Uuid,
    /// The field's `maxDepth`, if it caps population.
    pub max_depth: Option<u8>,
    /// The field's `filterOptions`: a `where` the linked document must match.
    pub filter_options: Option<Map<String, Value>>,
}

/// Reads a `{relationTo, value}` link to any collection; rich text checked the collection.
const ANY: RelationTo = RelationTo::Many(Vec::new());

/// Every relationship ID in a validated document, in schema order.
pub fn relations(fields: &[Field], doc: &Map<String, Value>) -> Vec<RelationRef> {
    let fields: &[Field] = &data_fields(fields);
    /// `at`: where validation names `obj`, which differs from `prefix` inside rich text.
    /// `key`: the schema position of `obj` (`RelationRef::field`).
    fn walk(
        fields: &[Field],
        obj: &Map<String, Value>,
        prefix: &str,
        at: &str,
        key: &str,
        out: &mut Vec<RelationRef>,
    ) {
        for f in fields {
            let Some(value) = obj.get(&f.name) else {
                continue;
            };
            let path = join(prefix, &f.name);
            let named = join(at, &f.name);
            let field = join(key, &f.name);
            let max_depth = f.kind.link().and_then(|l| l.max_depth);
            let filter_options = f.kind.link().and_then(|l| l.filter_options);
            // A link at `path` as stored for `relation_to`, if it is one.
            let found = |path: String, at: String, relation_to: &RelationTo, link: &Value| {
                let (slug, id) = match (relation_to, link) {
                    (RelationTo::One(slug), Value::String(id)) => (slug.as_str(), id.as_str()),
                    (RelationTo::Many(_), Value::Object(o)) => (
                        o.get("relationTo").and_then(Value::as_str)?,
                        o.get("value").and_then(Value::as_str)?,
                    ),
                    _ => return None,
                };
                Some(RelationRef {
                    path,
                    at,
                    field: field.clone(),
                    relation_to: slug.to_owned(),
                    id: Uuid::try_parse(id).ok()?,
                    max_depth,
                    filter_options: filter_options.cloned(),
                })
            };
            let link = f.kind.link();
            match (&f.kind, value) {
                (_, id) if link.is_some_and(|l| !l.has_many) => {
                    out.extend(found(path, named, link.expect("a link").relation_to, id))
                }
                (_, Value::Array(ids)) if link.is_some_and(|l| l.has_many) => {
                    let relation_to = link.expect("a link").relation_to;
                    for (i, id) in ids.iter().enumerate() {
                        out.extend(found(
                            format!("{path}.{i}"),
                            format!("{named}.{i}"),
                            relation_to,
                            id,
                        ));
                    }
                }
                (FieldKind::Group { fields }, Value::Object(inner)) => {
                    walk(fields, inner, &path, &named, &field, out)
                }
                (FieldKind::Array { .. } | FieldKind::Blocks { .. }, Value::Array(rows)) => {
                    for (i, row) in rows.iter().enumerate() {
                        if let Value::Object(inner) = row {
                            let row = format!("{path}.{i}");
                            let row_at = format!("{named}.{i}");
                            // Only a blocks row's `blockType` picks its schema; an array
                            // row's is a plain field, whatever its name.
                            let row_key = match &f.kind {
                                FieldKind::Blocks { .. } => join(&field, block_type(inner)),
                                _ => format!("{field}.[]"),
                            };
                            let fields = row_fields(&f.kind, inner);
                            walk(fields, inner, &row, &row_at, &row_key, out);
                        }
                    }
                }
                // The k-th link or block node in the text is `<field>.<k>`.
                (FieldKind::RichText { .. }, text) => {
                    for (k, (node, item)) in crate::richtext::items(text).into_iter().enumerate() {
                        let here = format!("{path}.{k}");
                        let node = format!("{named}.{node}");
                        match item {
                            crate::richtext::Item::Link(link) => {
                                out.extend(found(here, format!("{node}.value"), &ANY, link))
                            }
                            crate::richtext::Item::Block(attrs) => {
                                if let Some(Value::Object(inner)) = attrs.get("fields") {
                                    let fields_at = format!("{node}.fields");
                                    let node_key = join(&field, block_type(attrs));
                                    walk(
                                        node_fields(&f.kind, attrs),
                                        inner,
                                        &here,
                                        &fields_at,
                                        &node_key,
                                        out,
                                    );
                                }
                            }
                            // The node is a link of the text's, keyed as the field; its
                            // fields' links sit under its collection (`body.@media.credit`).
                            crate::richtext::Item::Upload(attrs) => {
                                let link =
                                    found(here.clone(), format!("{node}.value"), &ANY, attrs);
                                out.extend(link);
                                if let (Some(Value::Object(inner)), Some(obj)) =
                                    (attrs.get("fields"), attrs.as_object())
                                {
                                    let to = obj.get("relationTo").and_then(Value::as_str);
                                    walk(
                                        upload_fields(&f.kind, obj),
                                        inner,
                                        &here,
                                        &format!("{node}.fields"),
                                        &join(&field, &upload_node_key(to.unwrap_or(""))),
                                        out,
                                    );
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(fields, doc, "", "", "", &mut out);
    out
}

/// The block type a validated block row or node names; `""` only before validation.
fn block_type(row: &Map<String, Value>) -> &str {
    row.get("blockType").and_then(Value::as_str).unwrap_or("")
}

/// Replaces each relationship ID with `f(path, id)` wherever `f` returns a value. Paths are
/// the ones `relations` reports (`author`, `related.1`, `links.0.author`). Used to populate.
pub fn map_relations(
    fields: &[Field],
    doc: &mut Map<String, Value>,
    f: &mut impl FnMut(&str, &str) -> Option<Value>,
) {
    map_slots(&data_fields(fields), doc, "", &mut |path, slot| {
        if let Some(found) = slot.as_str().and_then(|id| f(path, id)) {
            *slot = found;
        }
    })
}

/// A document sent where a link's ID goes, as a read at depth gives it back, is its `id`:
/// what a client read can be saved as it is. An object with no document ID is left for
/// validation to refuse where it sits.
fn unpopulate(fields: &[Field], doc: &mut Map<String, Value>) {
    map_slots(fields, doc, "", &mut |_, slot| {
        if let Some(id) = slot
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| is_uuid(s))
        {
            *slot = id.to_owned().into();
        }
    })
}

/// Calls `f` on the place each link's ID goes, with the path `relations` reports: the link
/// itself for one collection, the `value` of a polymorphic or rich text link.
fn map_slots(
    fields: &[Field],
    doc: &mut Map<String, Value>,
    prefix: &str,
    f: &mut impl FnMut(&str, &mut Value),
) {
    // A link to one collection is its ID; any other is `{relationTo, value}`.
    fn slot<'v>(relation_to: &RelationTo, link: &'v mut Value) -> Option<&'v mut Value> {
        match relation_to {
            RelationTo::One(_) => Some(link),
            RelationTo::Many(_) => link.get_mut("value"),
        }
    }
    for field in fields {
        let Some(value) = doc.get_mut(&field.name) else {
            continue;
        };
        let path = join(prefix, &field.name);
        let link = field.kind.link();
        match (&field.kind, value) {
            (_, one) if link.is_some_and(|l| !l.has_many) => {
                if let Some(s) = slot(link.expect("a link").relation_to, one) {
                    f(&path, s)
                }
            }
            (_, Value::Array(links)) if link.is_some_and(|l| l.has_many) => {
                let relation_to = link.expect("a link").relation_to;
                for (i, one) in links.iter_mut().enumerate() {
                    if let Some(s) = slot(relation_to, one) {
                        f(&format!("{path}.{i}"), s)
                    }
                }
            }
            (FieldKind::Group { fields }, Value::Object(inner)) => {
                map_slots(fields, inner, &path, f)
            }
            (kind @ (FieldKind::Array { .. } | FieldKind::Blocks { .. }), Value::Array(rows)) => {
                for (i, row) in rows.iter_mut().enumerate() {
                    if let Value::Object(inner) = row {
                        map_slots(row_fields(kind, inner), inner, &format!("{path}.{i}"), f);
                    }
                }
            }
            (kind @ FieldKind::RichText { .. }, text) => {
                crate::richtext::each_item_mut(text, &mut |k, item| {
                    let here = format!("{path}.{k}");
                    match item {
                        crate::richtext::ItemMut::Link(link) => {
                            if let Some(s) = slot(&ANY, link) {
                                f(&here, s)
                            }
                        }
                        crate::richtext::ItemMut::Block(attrs) => {
                            let fields = node_fields(kind, attrs);
                            if let Some(Value::Object(inner)) = attrs.get_mut("fields") {
                                map_slots(fields, inner, &here, f);
                            }
                        }
                        crate::richtext::ItemMut::Upload(attrs) => {
                            if let Some(s) = attrs.get_mut("value") {
                                f(&here, s)
                            }
                            let fields = upload_fields(kind, attrs);
                            if let Some(Value::Object(inner)) = attrs.get_mut("fields") {
                                map_slots(fields, inner, &here, f);
                            }
                        }
                    }
                })
            }
            _ => {}
        }
    }
}

/// Calls `f` on every rich text value in `doc`, with its path (`body`, `layout.0.copy`), so
/// it can be rendered in place. Rich text inside a block node belongs to the text holding
/// it and isn't visited on its own.
pub fn rich_texts_mut(
    fields: &[Field],
    doc: &mut Map<String, Value>,
    f: &mut impl FnMut(&str, &FieldKind, &mut Value),
) {
    fn walk(
        fields: &[Field],
        doc: &mut Map<String, Value>,
        prefix: &str,
        f: &mut impl FnMut(&str, &FieldKind, &mut Value),
    ) {
        for field in fields {
            let Some(value) = doc.get_mut(&field.name) else {
                continue;
            };
            let path = join(prefix, &field.name);
            match (&field.kind, value) {
                (FieldKind::Group { fields }, Value::Object(inner)) => {
                    walk(fields, inner, &path, f)
                }
                (
                    kind @ (FieldKind::Array { .. } | FieldKind::Blocks { .. }),
                    Value::Array(rows),
                ) => {
                    for (i, row) in rows.iter_mut().enumerate() {
                        if let Value::Object(inner) = row {
                            walk(row_fields(kind, inner), inner, &format!("{path}.{i}"), f);
                        }
                    }
                }
                (kind @ FieldKind::RichText { .. }, text @ Value::Object(_)) => {
                    f(&path, kind, text)
                }
                _ => {}
            }
        }
    }
    walk(&data_fields(fields), doc, "", f)
}

/// `{"relationTo": "<allowed slug>", "value": "<uuid>"}` and nothing else.
fn is_link(v: &Value, relation_to: &RelationTo) -> bool {
    v.as_object().is_some_and(|o| {
        o.len() == 2
            && o.get("relationTo")
                .and_then(Value::as_str)
                .is_some_and(|s| relation_to.allows(s))
            && o.get("value").and_then(Value::as_str).is_some_and(is_uuid)
    })
}

fn canonical_link(link: &mut Value) {
    match link {
        Value::String(s) => canonical_id(s),
        Value::Object(o) => {
            if let Some(Value::String(s)) = o.get_mut("value") {
                canonical_id(s);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fields(v: Value) -> Vec<Field> {
        serde_json::from_value(v).expect("fields JSON should parse")
    }

    fn ok(fields: &[Field], input: Value) -> Map<String, Value> {
        validate_document(fields, &input, None).expect("should be valid")
    }

    fn errs(fields: &[Field], input: Value) -> Vec<(String, String)> {
        validate_document(fields, &input, None)
            .expect_err("should be invalid")
            .into_iter()
            .map(|e| (e.path, e.message))
            .collect()
    }

    fn e(path: &str, message: &str) -> (String, String) {
        (path.into(), message.into())
    }

    #[test]
    fn applies_defaults_on_create() {
        let f = fields(json!([
            {"name": "title", "type": "text", "required": true},
            {"name": "featured", "type": "boolean", "default": false}
        ]));
        assert_eq!(
            Value::Object(ok(&f, json!({"title": "Hello"}))),
            json!({"title": "Hello", "featured": false})
        );
    }

    #[test]
    fn a_group_left_out_still_has_its_required_fields_asked_for() {
        let f = fields(json!([
            {"name": "seo", "type": "group", "fields": [
                {"name": "title", "type": "text", "required": true},
                {"name": "deep", "type": "group", "fields": [
                    {"name": "x", "type": "text", "required": true}
                ]}
            ]},
            {"name": "on", "type": "checkbox"},
            {"name": "meta", "type": "group", "admin": {"condition": {"field": "on", "equals": true}},
             "fields": [{"name": "y", "type": "text", "required": true}]}
        ]));
        let asked = vec![
            e("seo.title", "is required"),
            e("seo.deep.x", "is required"),
        ];
        assert_eq!(errs(&f, json!({})), asked);
        assert_eq!(errs(&f, json!({"seo": null})), asked);
        // Updating it away is refused too.
        let stored = ok(&f, json!({"seo": {"title": "a", "deep": {"x": "b"}}}));
        assert_eq!(
            validate_document(&f, &json!({"seo": null}), Some(&stored)).unwrap_err(),
            asked
                .iter()
                .map(|(path, message)| error(path.clone(), message))
                .collect::<Vec<_>>()
        );
        // A draft waits for publishing; a group a condition hides asks for nothing.
        assert!(validate_document_in(Mode::Draft, &f, &json!({}), None).is_ok());
        let mut shown = asked.clone();
        shown.push(e("meta.y", "is required"));
        assert_eq!(errs(&f, json!({"on": true})), shown);
    }

    #[test]
    fn required_fields_must_be_present_and_not_blank() {
        let f = fields(json!([{"name": "title", "type": "text", "required": true}]));
        assert_eq!(errs(&f, json!({})), vec![e("title", "is required")]);
        assert_eq!(
            errs(&f, json!({"title": "   "})),
            vec![e("title", "is required")]
        );
        assert_eq!(
            errs(&f, json!({"title": null})),
            vec![e("title", "is required")]
        );
    }

    #[test]
    fn drafts_skip_required_and_nothing_else() {
        let f = fields(json!([
            {"name": "title", "type": "text", "required": true, "maxLength": 3},
            {"name": "seo", "type": "group", "fields": [
                {"name": "title", "type": "text", "required": true}
            ]},
            {"name": "layout", "type": "blocks", "required": true, "blocks": [
                {"slug": "hero", "fields": [{"name": "heading", "type": "text", "required": true}]}
            ]},
            {"name": "body", "type": "richText", "required": true, "blocks": [
                {"slug": "note", "fields": [{"name": "text", "type": "text", "required": true}]}
            ]}
        ]));
        let draft = |input: Value| validate_document_in(Mode::Draft, &f, &input, None);
        let id = Uuid::now_v7().to_string();
        let body = json!({"type": "doc", "content": [{"type": "block", "attrs":
            {"id": id, "blockType": "note", "fields": {}}}]});
        let half_written = json!({"seo": {}, "layout": [{"blockType": "hero"}], "body": body});
        assert!(draft(json!({})).is_ok());
        assert!(draft(half_written.clone()).is_ok());
        assert!(
            validate_document_in(Mode::Full, &f, &half_written, None).is_err(),
            "a full save still needs them"
        );
        // Everything that isn't about a missing value is still checked.
        let bad = draft(json!({"title": "long", "layout": [{}]})).unwrap_err();
        let bad: Vec<_> = bad.into_iter().map(|e| (e.path, e.message)).collect();
        assert_eq!(
            bad,
            vec![
                e("title", "must be at most 3 characters"),
                e("layout.0.blockType", "is required")
            ]
        );
    }

    #[test]
    fn a_field_a_condition_hides_is_not_required_but_still_checked() {
        let on = json!({"field": "seo.enabled", "equals": true});
        let f = fields(json!([
            {"name": "seo", "type": "group", "fields": [{"name": "enabled", "type": "checkbox"}]},
            {"name": "description", "type": "text", "required": true, "maxLength": 3,
             "admin": {"condition": on}},
            // What's inside a hidden layout or group is hidden too, as the admin draws it.
            {"type": "collapsible", "label": "More", "admin": {"condition": on}, "fields": [
                {"name": "summary", "type": "text", "required": true}
            ]},
            {"type": "tabs", "admin": {"condition": on}, "tabs": [
                {"name": "extra", "label": "Extra", "fields": [
                    {"name": "note", "type": "text", "required": true}
                ]}
            ]},
            {"name": "meta", "type": "group", "admin": {"condition": on}, "fields": [
                {"name": "rows", "type": "array", "fields": [
                    {"name": "x", "type": "text", "required": true}
                ]}
            ]}
        ]));
        let off = json!({"seo": {"enabled": false}, "extra": {}, "meta": {"rows": [{}]}});
        ok(&f, off.clone());
        let mut long = off.clone();
        long["description"] = json!("abcd");
        assert_eq!(
            errs(&f, long),
            vec![e("description", "must be at most 3 characters")]
        );
        assert_eq!(
            errs(
                &f,
                json!({"seo": {"enabled": true}, "extra": {}, "meta": {"rows": [{}]}})
            ),
            vec![
                e("description", "is required"),
                e("summary", "is required"),
                e("extra.note", "is required"),
                e("meta.rows.0.x", "is required"),
            ]
        );
    }

    #[test]
    fn many_unknown_fields_are_cheap_and_listed_up_to_a_cap() {
        let f = fields(json!([{"name": "title", "type": "text"}]));
        let input: Map<String, Value> = (0..20_000)
            .map(|i| (format!("k{i:05}"), json!("x")))
            .collect();
        let start = crate::cpu_time();
        let got = errs(&f, Value::Object(input));
        // Linear work is milliseconds even in a debug build; quadratic was most of a minute.
        assert!(crate::cpu_time() - start < std::time::Duration::from_secs(3));
        assert_eq!(got.len(), MAX_UNKNOWN + 1);
        assert_eq!(got[0], e("k00000", "unknown field"));
        assert_eq!(
            got[MAX_UNKNOWN],
            e("k00100", "unknown field, and 19899 more not listed")
        );
    }

    #[test]
    fn many_fields_beside_many_row_errors_and_unknown_keys_are_cheap() {
        // 2,000 fields set, a list of 100,000 bad rows and 1,000 stray keys: each known
        // key is checked against what the errors name, once.
        let mut schema: Vec<Value> = (0..2_000)
            .map(|i| json!({"name": format!("f{i}"), "type": "text"}))
            .collect();
        schema.push(json!({"name": "links", "type": "array",
            "fields": [{"name": "url", "type": "text"}]}));
        let f = fields(Value::Array(schema));
        let mut input: Map<String, Value> = (0..2_000)
            .map(|i| (format!("f{i}"), json!("x")))
            .chain((0..1_000).map(|i| (format!("k{i:05}"), json!("x"))))
            .collect();
        let rows: Vec<Value> = (0..100_000).map(|_| json!({"url": 1})).collect();
        input.insert("links".into(), Value::Array(rows));
        let start = crate::cpu_time();
        let got = errs(&f, Value::Object(input));
        // Linear work is well under a second even in a debug build; keys times errors took
        // many seconds.
        assert!(crate::cpu_time() - start < std::time::Duration::from_secs(3));
        // The rows fill the list up to the cap, beside the unknown keys.
        assert_eq!(got.len(), MAX_ERRORS + 1);
        assert!(got.contains(&e("k00100", "unknown field, and 899 more not listed")));
        assert!(got.contains(&e("links.0.url", "expected text")));
        assert_eq!(got[MAX_ERRORS], e("", MORE_ERRORS));
    }

    #[test]
    fn a_body_of_millions_of_bad_rows_is_refused_with_a_short_list() {
        // About 10 MiB of `1,` rows: each list kind used to answer one error a row,
        // gigabytes of them.
        let f = fields(json!([
            {"name": "rows", "type": "array", "fields": [{"name": "a", "type": "text"}]},
            {"name": "tags", "type": "text", "hasMany": true},
            {"name": "layout", "type": "blocks", "blocks": [
                {"slug": "hero", "fields": [{"name": "t", "type": "text", "required": true}]},
                {"slug": "quote", "fields": []}]}
        ]));
        for key in ["rows", "tags", "layout"] {
            let mut input = Map::new();
            input.insert(key.into(), Value::Array(vec![json!(1); 5_000_000]));
            let start = crate::cpu_time();
            let got = errs(&f, Value::Object(input));
            assert!(
                crate::cpu_time() - start < std::time::Duration::from_secs(3),
                "{key}"
            );
            assert_eq!(got.len(), MAX_ERRORS + 1, "{key}");
            assert_eq!(got[MAX_ERRORS], e("", MORE_ERRORS), "{key}");
        }
        // 10 MiB holds about 500,000 rows of `{"blockType":"nope"},`. The body is built
        // without json!, which would copy every row: 5,000,000 rows copied took 14 GB.
        let layout = |row: Value| {
            Value::Object(Map::from_iter([(
                "layout".to_string(),
                Value::Array(vec![row; 500_000]),
            )]))
        };
        // Each bad row of a block list says what's wrong; only the first lists the types.
        let got = errs(&f, layout(json!({"blockType": "nope"})));
        assert_eq!(got.len(), MAX_ERRORS + 1);
        assert_eq!(
            got[0],
            e("layout.0.blockType", "expected one of: hero, quote")
        );
        assert_eq!(
            got[1],
            e(
                "layout.1.blockType",
                "expected one of the types listed for layout.0"
            )
        );
        assert_eq!(
            errs(&f, layout(json!({"blockType": "hero"}))).len(),
            MAX_ERRORS + 1
        );
    }

    #[test]
    fn markdown_is_found_wherever_it_would_be_converted() {
        let f = fields(json!([
            {"name": "body", "type": "richText"},
            {"name": "seo", "type": "group", "fields": [{"name": "body", "type": "richText"}]},
            {"name": "rows", "type": "array", "fields": [{"name": "body", "type": "richText"}]},
            {"name": "layout", "type": "blocks", "blocks": [
                {"slug": "copy", "fields": [{"name": "body", "type": "richText"}]}]},
            {"name": "note", "type": "json"}
        ]));
        let md = json!({"format": "markdown", "value": "# Hi"});
        let doc = json!({"type": "doc", "content": []});
        for input in [
            json!({"body": md}),
            json!({"seo": {"body": md}}),
            json!({"rows": [{"body": doc}, {"body": md}]}),
            json!({"layout": [{"blockType": "copy", "body": md}]}),
            json!({"body": {"format": 0}}),
        ] {
            assert!(has_markdown(&f, &input), "{input}");
        }
        for input in [
            json!({"body": doc, "seo": {"body": doc}, "rows": [{"body": doc}], "layout": [
                {"blockType": "copy", "body": doc}]}),
            json!({"note": md}),
            json!({"layout": [{"blockType": "nope", "body": md}]}),
            json!("not an object"),
        ] {
            assert!(!has_markdown(&f, &input), "{input}");
        }
    }

    #[test]
    fn many_bad_markdown_values_are_refused_with_a_short_list() {
        let f = fields(json!([{"name": "rows", "type": "array",
            "fields": [{"name": "body", "type": "richText"}]}]));
        // Not json!({"rows": vec![..]}), which would copy every row.
        let rows = Value::Array(vec![json!({"body": {"format": 0}}); 500_000]);
        let mut input = Value::Object(Map::from_iter([("rows".to_string(), rows)]));
        let got = markdown_inputs(&f, &mut input, &|_| true).unwrap_err();
        assert_eq!(got.len(), MAX_ERRORS + 1);
        assert_eq!(got[0].path, "rows.0.body");
        assert_eq!(got[MAX_ERRORS], error(String::new(), MORE_ERRORS));
    }

    #[test]
    fn rejects_unknown_fields_and_non_objects() {
        let f = fields(json!([{"name": "title", "type": "text"}]));
        assert_eq!(
            errs(&f, json!({"title": "x", "extra": 1})),
            vec![e("extra", "unknown field")]
        );
        assert_eq!(
            errs(&f, json!(["title"])),
            vec![e("", "expected a JSON object")]
        );
    }

    #[test]
    fn counts_text_length_in_characters_not_bytes() {
        let f = fields(json!([{"name": "t", "type": "text", "minLength": 2, "maxLength": 4}]));
        ok(&f, json!({"t": "café"})); // 4 characters, 5 bytes
        assert_eq!(
            errs(&f, json!({"t": "cafés"})),
            vec![e("t", "must be at most 4 characters")]
        );
        assert_eq!(
            errs(&f, json!({"t": "é"})),
            vec![e("t", "must be at least 2 characters")]
        );
        assert_eq!(errs(&f, json!({"t": 5})), vec![e("t", "expected text")]);
    }

    #[test]
    fn numbers() {
        let f =
            fields(json!([{"name": "n", "type": "number", "integer": true, "min": 0, "max": 10}]));
        ok(&f, json!({"n": 3}));
        assert_eq!(
            errs(&f, json!({"n": 3.5})),
            vec![e("n", "expected a whole number")]
        );
        assert_eq!(
            errs(&f, json!({"n": -1})),
            vec![e("n", "must be at least 0")]
        );
        assert_eq!(
            errs(&f, json!({"n": 11})),
            vec![e("n", "must be at most 10")]
        );
        assert_eq!(
            errs(&f, json!({"n": "3"})),
            vec![e("n", "expected a number")]
        );
    }

    #[test]
    fn booleans() {
        let f = fields(json!([{"name": "b", "type": "boolean"}]));
        ok(&f, json!({"b": true}));
        assert_eq!(
            errs(&f, json!({"b": "yes"})),
            vec![e("b", "expected true or false")]
        );
    }

    #[test]
    fn dates() {
        let f = fields(json!([
            {"name": "day", "type": "date", "dateOnly": true},
            {"name": "at", "type": "date"}
        ]));
        ok(
            &f,
            json!({"day": "2026-10-12", "at": "2026-10-12T09:30:00Z"}),
        );
        assert_eq!(
            errs(&f, json!({"day": "2026-13-01"})),
            vec![e("day", "expected a date like 2026-10-12")]
        );
        assert_eq!(
            errs(&f, json!({"at": "2026-10-12"})),
            vec![e("at", "expected a date-time like 2026-10-12T09:30:00Z")]
        );
    }

    #[test]
    fn emails_and_urls() {
        let f =
            fields(json!([{"name": "email", "type": "email"}, {"name": "site", "type": "url"}]));
        ok(
            &f,
            json!({"email": "jo@example.com", "site": "https://example.com/a"}),
        );
        ok(&f, json!({"email": "jo.x+tag@example.com"}));
        ok(
            &f,
            json!({"email": format!("{}@example.com", "a".repeat(64))}),
        );
        let too_long = format!("{}@example.com", "a".repeat(65));
        for bad in [
            "jo@example..com",
            "jo..x@example.com",
            ".jo@example.com",
            "jo.@example.com",
            "jo@example.com.",
            too_long.as_str(),
            "jo\u{7}@example.com",
            "jo",
            "jo@",
            "@example.com",
            "jo@example",
            "jo @example.com",
            "jo@.example.com",
            "jo\u{7f}@example.com",
            "jo\u{1b}[31m@example.com",
            "jo\u{202e}moc@example.com",
            "jo\u{2066}@example.com",
            "<jo>@example.com",
            "\"jo\"@example.com",
            "ad\u{200b}min@example.com",
            "ad\u{ad}min@example.com",
            "ad\u{61c}min@example.com",
            "ad\u{200f}min@example.com",
            "ad\u{2060}min@example.com",
            "ad\u{2064}min@example.com",
            "\u{feff}admin@example.com",
            // Fillers and other characters that show as nothing.
            "ad\u{3164}min@example.com",
            "ad\u{115f}min@example.com",
            "ad\u{1160}min@example.com",
            "ad\u{ffa0}min@example.com",
            "ad\u{180e}min@example.com",
            "ad\u{2800}min@example.com",
            "ad\u{34f}min@example.com",
            "ad\u{fe0f}min@example.com",
            "ad\u{e0100}min@example.com",
            "ad\u{e0041}min@example.com",
            "ad\u{206f}min@example.com",
            "ad\u{600}min@example.com",
            "ad\u{fff9}min@example.com",
            "ad\u{1d173}min@example.com",
            "ad\u{16fe4}min@example.com",
        ] {
            assert_eq!(
                errs(&f, json!({"email": bad})),
                vec![e("email", "expected an email address")],
                "{bad}"
            );
        }
        for bad in [
            "example.com",
            "javascript:alert(1)",
            "ftp://example.com",
            "https://",
        ] {
            assert_eq!(
                errs(&f, json!({"site": bad})),
                vec![e("site", "expected an http or https URL")],
                "{bad}"
            );
        }
    }

    #[test]
    fn selects() {
        let f = fields(json!([
            {"name": "one", "type": "select", "options": ["a", "b"]},
            {"name": "many", "type": "select", "options": ["a", "b"], "multiple": true}
        ]));
        ok(&f, json!({"one": "a", "many": ["a", "b"]}));
        assert_eq!(
            errs(&f, json!({"one": "c"})),
            vec![e("one", "expected one of: a, b")]
        );
        assert_eq!(
            errs(&f, json!({"many": "a"})),
            vec![e("many", "expected a list of: a, b")]
        );
        assert_eq!(
            errs(&f, json!({"many": ["a", "z"]})),
            vec![e("many", "expected a list of: a, b")]
        );
    }

    #[test]
    fn nested_errors_carry_their_path() {
        let f = fields(json!([
            {"name": "seo", "type": "group", "fields": [{"name": "title", "type": "text", "required": true}]},
            {"name": "links", "type": "array", "minRows": 1, "maxRows": 2, "fields": [{"name": "url", "type": "url"}]}
        ]));
        assert_eq!(
            errs(&f, json!({"seo": {}, "links": [{"url": "nope"}, 3]})),
            vec![
                e("seo.title", "is required"),
                e("links.0.url", "expected an http or https URL"),
                e("links.1", "expected an object")
            ]
        );
        assert_eq!(
            errs(&f, json!({"seo": {"title": "x"}, "links": []})),
            vec![e("links", "must have at least 1 row")]
        );
        assert_eq!(
            errs(&f, json!({"seo": {"title": "x"}, "links": [{}, {}, {}]})),
            vec![e("links", "must have at most 2 rows")]
        );
        assert_eq!(
            errs(&f, json!({"seo": "x"})),
            vec![e("seo", "expected an object")]
        );
    }

    #[test]
    fn rejects_nul_characters_anywhere() {
        let f = fields(json!([{"name": "t", "type": "text"}, {"name": "data", "type": "json"}]));
        assert_eq!(
            errs(&f, json!({"t": "a\u{0}b"})),
            vec![e("t", "must not contain the NUL character")]
        );
        assert_eq!(
            errs(&f, json!({"data": {"k\u{0}": ["x\u{0}"]}})),
            vec![e("data", "must not contain the NUL character")]
        );
    }

    #[test]
    fn date_times_are_stored_in_utc() {
        let f = fields(json!([
            {"name": "at", "type": "date"},
            {"name": "times", "type": "array", "fields": [{"name": "at", "type": "date"}]}
        ]));
        let doc = ok(
            &f,
            json!({"at": "2026-10-12T09:30:00+02:00", "times": [{"at": "2026-10-12T00:15:00-01:00"}]}),
        );
        assert_eq!(
            Value::Object(doc),
            json!({"at": "2026-10-12T07:30:00.000Z", "times": [{"at": "2026-10-12T01:15:00.000Z"}]})
        );
    }

    #[test]
    fn update_merges_and_null_removes() {
        let f = fields(json!([
            {"name": "title", "type": "text", "required": true},
            {"name": "summary", "type": "textarea"},
            {"name": "featured", "type": "boolean", "default": false}
        ]));
        let existing = json!({"title": "Old", "summary": "S"})
            .as_object()
            .unwrap()
            .clone();
        let merged = validate_document(
            &f,
            &json!({"title": "New", "summary": null}),
            Some(&existing),
        )
        .unwrap();
        // `featured` stays absent: defaults only apply on create.
        assert_eq!(Value::Object(merged), json!({"title": "New"}));
        let err = validate_document(&f, &json!({"title": null}), Some(&existing)).unwrap_err();
        assert_eq!(
            err,
            vec![FieldError {
                path: "title".into(),
                message: "is required".into()
            }]
        );
    }

    #[test]
    fn slugs_are_generated_and_validated() {
        let f = fields(json!([
            {"name": "title", "type": "text"},
            {"name": "slug", "type": "slug", "from": "title"}
        ]));
        assert_eq!(
            ok(&f, json!({"title": "Hello, World! Café"}))["slug"],
            "hello-world-café"
        );
        assert_eq!(
            ok(&f, json!({"title": "x", "slug": "my-own"}))["slug"],
            "my-own"
        );
        // A long title gives the longest slug allowed, cut between characters and words.
        let title = format!("{} b{}", "a".repeat(199), "é".repeat(100));
        assert_eq!(ok(&f, json!({"title": title}))["slug"], "a".repeat(199));
        let title = format!("{}é{}", "a".repeat(198), "b".repeat(100));
        assert_eq!(
            ok(&f, json!({"title": title}))["slug"],
            format!("{}é", "a".repeat(198))
        );
        let title = format!("{}éé", "a".repeat(197));
        assert_eq!(
            ok(&f, json!({"title": title}))["slug"],
            format!("{}é", "a".repeat(197))
        );
        for bad in ["Has-Caps", "two--dashes", "-lead", "trail-", "sp ace", ""] {
            assert_eq!(
                errs(&f, json!({"slug": bad})),
                vec![e(
                    "slug",
                    "expected lowercase letters, digits and single hyphens, like my-first-post"
                )],
                "{bad}"
            );
        }
    }

    #[test]
    fn relationships_hold_document_ids() {
        let f = fields(json!([
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "related", "type": "relationship", "relationTo": "posts", "hasMany": true}
        ]));
        let id = "0199D5C4-0000-7000-8000-000000000001";
        let doc = ok(&f, json!({"author": id, "related": [id]}));
        assert_eq!(
            doc["author"],
            id.to_lowercase(),
            "IDs are stored in canonical form"
        );
        assert_eq!(
            errs(&f, json!({"author": "nope"})),
            vec![e("author", "expected a document ID")]
        );
        assert_eq!(
            errs(&f, json!({"related": id})),
            vec![e("related", "expected a list of document IDs")]
        );
    }

    #[test]
    fn upload_fields_validate_and_link_like_relationships() {
        let f = fields(json!([
            {"name": "cover", "type": "upload", "relationTo": "media", "maxDepth": 2,
             "filterOptions": {"mimeType": {"like": "image"}}},
            {"name": "files", "type": "upload", "relationTo": ["media", "downloads"],
             "hasMany": true, "maxRows": 2}
        ]));
        let a = "0199D5C4-0000-7000-8000-00000000000A";
        let b = "0199d5c4-0000-7000-8000-00000000000b";
        let doc = ok(
            &f,
            json!({"cover": a, "files": [{"relationTo": "downloads", "value": b}]}),
        );
        assert_eq!(doc["cover"], a.to_lowercase());
        let found = relations(&f, &doc);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].max_depth, Some(2));
        assert_eq!(
            found[0].filter_options,
            Some(
                json!({"mimeType": {"like": "image"}})
                    .as_object()
                    .unwrap()
                    .clone()
            )
        );
        assert_eq!(
            (
                found[1].path.as_str(),
                found[1].relation_to.as_str(),
                found[1].filter_options.as_ref()
            ),
            ("files.0", "downloads", None)
        );
        let link = |id: &str| json!({"relationTo": "media", "value": id});
        assert_eq!(
            errs(&f, json!({"files": [link(a), link(b), link(a)]})),
            vec![e("files", "must have at most 2 rows")]
        );
        assert_eq!(
            errs(&f, json!({"cover": "nope"})),
            vec![e("cover", "expected a document ID")]
        );
    }

    #[test]
    fn relations_are_found_everywhere() {
        let f = fields(json!([
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "related", "type": "relationship", "relationTo": "posts", "hasMany": true},
            {"name": "links", "type": "array", "fields": [
                {"name": "author", "type": "relationship", "relationTo": "authors"}
            ]}
        ]));
        let a = "0199d5c4-0000-7000-8000-00000000000a";
        let b = "0199d5c4-0000-7000-8000-00000000000b";
        let doc = ok(
            &f,
            json!({"author": a, "related": [a, b], "links": [{}, {"author": b}]}),
        );
        let found: Vec<(String, String, String)> = relations(&f, &doc)
            .into_iter()
            .map(|r| (r.path, r.relation_to, r.id.to_string()))
            .collect();
        let expected: Vec<(String, String, String)> = [
            ("author", "authors", a),
            ("related.0", "posts", a),
            ("related.1", "posts", b),
            ("links.1.author", "authors", b),
        ]
        .into_iter()
        .map(|(p, r, i)| (p.into(), r.into(), i.into()))
        .collect();
        assert_eq!(found, expected);

        let mut doc = doc;
        map_relations(&f, &mut doc, &mut |_, id| {
            (id == b).then(|| json!({"id": b, "name": "Bee"}))
        });
        assert_eq!(doc["author"], a, "unmatched IDs stay as they are");
        assert_eq!(doc["related"][1]["name"], "Bee");
        assert_eq!(doc["links"][1]["author"]["name"], "Bee");
    }

    #[test]
    fn links_stored_before_a_field_narrowed_stay_until_sent() {
        // `notes` was taken off every text after these links were stored.
        let text = |name: &str| {
            json!({"name": name, "type": "richText", "relationTo": ["posts", "media"],
                   "upload": {"collections": {"media": {}}}})
        };
        let f = fields(json!([
            {"name": "title", "type": "text"},
            text("body"),
            {"name": "meta", "type": "group", "fields": [text("body")]},
            {"name": "rows", "type": "array", "fields": [text("copy")]}
        ]));
        let id = "0199d5c4-0000-7000-8000-00000000000a";
        let stale = json!({"type": "doc", "content": [
            {"type": "paragraph", "content": [{"type": "text", "text": "see", "marks": [
                {"type": "link", "attrs": {"doc": {"relationTo": "notes", "value": id}}}
            ]}]},
            {"type": "relationship", "attrs": {"relationTo": "notes", "value": id}},
            {"type": "upload", "attrs": {"relationTo": "photos", "value": id}},
            {"type": "upload", "attrs": {"relationTo": "posts", "value": id}}
        ]});
        let stored = json!({"title": "a", "body": stale, "meta": {"body": stale},
                            "rows": [{"copy": stale}]});
        let stored = stored.as_object().unwrap();
        let write = |input: Value| {
            validate_document_as(Mode::Full, &f, &input, Some(stored), &|_, _| true)
                .map_err(|e| e.into_iter().map(|e| e.path).collect::<Vec<_>>())
        };
        // Carried over, at any depth a group merges to: kept as stored.
        let saved = write(json!({"title": "b", "meta": {}})).unwrap();
        assert_eq!(saved["body"], stale);
        assert_eq!(saved["meta"]["body"], stale);
        // Sent, even unchanged: judged as any write is, each node the field no longer takes.
        let at = |node: &Value| {
            let body = json!({"type": "doc", "content": [node]});
            write(json!({"meta": {"body": body}})).unwrap_err()
        };
        let nodes = stale["content"].as_array().unwrap();
        assert_eq!(
            at(&nodes[0]),
            ["meta.body.content.0.content.0.marks.0.attrs.doc.relationTo"]
        );
        assert_eq!(at(&nodes[1]), ["meta.body.content.0.attrs.relationTo"]);
        assert_eq!(at(&nodes[2]), ["meta.body.content.0.attrs.relationTo"]);
        assert_eq!(at(&nodes[3]), ["meta.body.content.0.attrs.relationTo"]);
        assert!(write(json!({"body": stale})).is_err());
        assert!(write(json!({"rows": [{"copy": stale}]})).is_err());
        // Only a write is spared: what a schema change counts as invalid still is.
        assert!(validate_document(&f, &json!({}), Some(stored)).is_err());
    }

    #[test]
    fn populated_documents_save_as_their_ids() {
        let up = |name: &str| json!({"name": name, "type": "upload", "relationTo": "media"});
        let f = fields(json!([
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "related", "type": "relationship", "relationTo": "posts", "hasMany": true},
            {"name": "link", "type": "relationship", "relationTo": ["posts", "pages"]},
            {"name": "more", "type": "relationship", "relationTo": ["posts", "pages"], "hasMany": true},
            up("cover"),
            {"name": "meta", "type": "group", "fields": [up("image")]},
            {"name": "layout", "type": "blocks", "blocks": [{"slug": "hero", "fields": [up("image")]}]},
            {"name": "body", "type": "richText", "relationTo": ["posts", "media"],
             "blocks": [{"slug": "card", "fields": [up("image")]}],
             "upload": {"collections": {"media": {}}}}
        ]));
        let id = "0199D5C4-0000-7000-8000-00000000000A";
        let bare = id.to_lowercase();
        // As a read at depth gives it back: the whole document, its own links populated too.
        let doc = json!({"id": id, "title": "T", "value": "x", "author": {"id": id}});
        let link = |to: &str| json!({"relationTo": to, "value": doc});
        let body = json!({"type": "doc", "content": [
            {"type": "paragraph", "content": [{"type": "text", "text": "see", "marks": [
                {"type": "link", "attrs": {"doc": link("posts")}}
            ]}]},
            {"type": "relationship", "attrs": link("posts")},
            {"type": "upload", "attrs": link("media")},
            {"type": "block", "attrs": {"blockType": "card", "fields": {"image": doc}}}
        ]});
        let saved = ok(
            &f,
            json!({
                "author": doc, "related": [doc, id], "link": link("pages"),
                "more": [link("posts"), {"relationTo": "pages", "value": id}],
                "cover": doc, "meta": {"image": doc},
                "layout": [{"blockType": "hero", "image": doc}], "body": body
            }),
        );
        let ids: Vec<(String, String)> = relations(&f, &saved)
            .into_iter()
            .map(|r| (r.path, r.id.to_string()))
            .collect();
        assert_eq!(ids.len(), 13, "{ids:?}");
        assert!(ids.iter().all(|(_, i)| *i == bare), "{ids:?}");
        // What's stored is the ID alone, in canonical form, wherever the link sat.
        assert_eq!(saved["author"], bare);
        assert_eq!(saved["related"], json!([bare, bare]));
        assert_eq!(saved["link"], json!({"relationTo": "pages", "value": bare}));
        assert_eq!(
            saved["more"][0],
            json!({"relationTo": "posts", "value": bare})
        );
        assert_eq!(
            (&saved["cover"], &saved["meta"]["image"]),
            (&json!(bare), &json!(bare))
        );
        assert_eq!(saved["layout"][0]["image"], bare);
        let content = &saved["body"]["content"];
        assert_eq!(
            content[0]["content"][0]["marks"][0]["attrs"]["doc"]["value"],
            bare
        );
        assert_eq!(
            content[1]["attrs"],
            json!({"relationTo": "posts", "value": bare})
        );
        assert_eq!(
            content[2]["attrs"],
            json!({"relationTo": "media", "value": bare})
        );
        assert_eq!(content[3]["attrs"]["fields"]["image"], bare);

        // An object without a document ID is still refused where it sits.
        for bad in [
            json!({}),
            json!({"id": "nope"}),
            json!({"id": 7}),
            json!({"title": "T"}),
        ] {
            assert_eq!(
                errs(&f, json!({"author": bad})),
                vec![e("author", "expected a document ID")],
                "{bad}"
            );
            assert_eq!(
                errs(&f, json!({"related": [id, bad]})),
                vec![e("related", "expected a list of document IDs")],
                "{bad}"
            );
            let one = "expected a link like {\"relationTo\": \"<collection>\", \"value\": \"<document ID>\"} to one of: posts, pages";
            assert_eq!(
                errs(&f, json!({"link": {"relationTo": "posts", "value": bad}})),
                vec![e("link", one)],
                "{bad}"
            );
            let node = json!({"type": "doc", "content": [
                {"type": "relationship", "attrs": {"relationTo": "posts", "value": bad}}
            ]});
            let refused = errs(&f, json!({"body": node}));
            assert_eq!(refused.len(), 1, "{bad}: {refused:?}");
            assert!(
                refused[0].0.starts_with("body.content.0.attrs"),
                "{refused:?}"
            );
        }
        // A populated document is a link's ID, not a polymorphic link.
        assert!(!errs(&f, json!({"link": doc})).is_empty());
    }

    #[test]
    fn a_sent_text_finds_the_stored_one_it_replaces() {
        let text = json!({"name": "copy", "type": "richText"});
        let f = fields(json!([
            text,
            {"name": "meta", "type": "group", "fields": [text]},
            {"name": "rows", "type": "array", "fields": [text, {"name": "title", "type": "text"}]},
            {"name": "layout", "type": "blocks", "blocks": [
                {"slug": "a", "fields": [text]}, {"slug": "b", "fields": [text]}
            ]}
        ]));
        let doc = json!({"type": "doc", "content": []});
        let (x, y) = (
            "0199d5c4-0000-7000-8000-00000000000a",
            "0199d5c4-0000-7000-8000-00000000000b",
        );
        let row = |title: &str| json!({"title": title, "copy": doc});
        let stored = json!({"copy": doc, "meta": {"copy": doc}, "rows": [row("one"), row("two")],
            "layout": [{"id": x, "blockType": "a", "copy": doc}, {"id": y, "blockType": "a", "copy": doc}]});
        let stored = stored.as_object().unwrap();
        let at = |sent: Value, path: &str| {
            stored_paths(&f, &[path], sent.as_object().unwrap(), stored, &|_| true).remove(0)
        };
        // A block row by its ID, in any case, wherever it moved; not if its type changed, or
        // it's new.
        let layout = json!({"layout": [
            {"id": y.to_uppercase(), "blockType": "a", "copy": doc},
            {"id": x, "blockType": "b", "copy": doc},
            {"blockType": "a", "copy": doc}
        ]});
        assert_eq!(
            at(layout.clone(), "layout.0.copy").as_deref(),
            Some("layout.1.copy")
        );
        assert_eq!(at(layout.clone(), "layout.1.copy"), None);
        assert_eq!(at(layout, "layout.2.copy"), None);
        let top = json!({"copy": doc, "meta": {"copy": doc}});
        assert_eq!(at(top.clone(), "copy").as_deref(), Some("copy"));
        assert_eq!(at(top, "meta.copy").as_deref(), Some("meta.copy"));
        // A list row by index while the list keeps its length.
        let edited = json!({"rows": [row("One"), row("two")]});
        assert_eq!(at(edited, "rows.0.copy").as_deref(), Some("rows.0.copy"));
        // Once a row went, by what else it holds, never by index.
        let deleted = json!({"rows": [row("two")]});
        assert_eq!(at(deleted, "rows.0.copy").as_deref(), Some("rows.1.copy"));
        let added = json!({"rows": [row("new"), row("one"), row("two")]});
        assert_eq!(at(added.clone(), "rows.0.copy"), None);
        assert_eq!(at(added, "rows.2.copy").as_deref(), Some("rows.1.copy"));
        // Nothing else tells the rows apart: none of them.
        let bare = json!({"rows": [{"copy": doc}]});
        assert_eq!(at(bare, "rows.0.copy"), None);
        let twins = json!({"rows": [row("two"), row("two"), row("one")]});
        assert_eq!(at(twins, "rows.0.copy"), None);
    }

    #[test]
    fn list_rows_match_on_what_the_writer_reads_as_stored() {
        let f = fields(json!([{"name": "rows", "type": "array", "fields": [
            {"name": "id", "type": "text"},
            {"name": "title", "type": "text"},
            {"name": "secret", "type": "text"},
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "when", "type": "date"},
            {"name": "rank", "type": "number"},
            {"name": "copy", "type": "richText"},
            {"name": "other", "type": "richText"}
        ]}]));
        let doc = |s: &str| json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": s}]}]});
        let author = "0199d5c4-0000-7000-8000-00000000000a";
        // Row `id` values that look like row IDs.
        let (u, v) = (
            "0199d5c4-0000-7000-8000-0000000000b1",
            "0199d5c4-0000-7000-8000-0000000000b2",
        );
        let row = |id: &str, title: &str, secret: &str| {
            json!({"id": id, "title": title, "secret": secret, "author": author,
                "when": "2026-01-01T00:00:00.000Z", "rank": 1, "copy": doc("c"), "other": doc(title)})
        };
        let stored = json!({"rows": [row(u, "a", "s1"), row(v, "b", "s2")]});
        let stored = stored.as_object().unwrap();
        // The writer doesn't read `secret`, so what they send there decides nothing.
        let shows = |path: &str| !path.ends_with(".secret");
        let at = |sent: Value| {
            let sent = json!({ "rows": sent });
            let paths: Vec<String> = (0..sent["rows"].as_array().unwrap().len())
                .map(|i| format!("rows.{i}.copy"))
                .collect();
            let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
            stored_paths(&f, &paths, sent.as_object().unwrap(), stored, &shows)
        };
        // A field named `id` is a value, not the row's identity: rows sharing one aren't
        // all that stored row, and a row naming another row's `id` doesn't become it.
        let dup = |title: &str| {
            let mut r = row(u, title, "s1");
            r["other"] = doc("x");
            r
        };
        assert_eq!(
            at(json!([dup("x"), dup("y"), dup("z")])),
            vec![None, None, None]
        );
        assert_eq!(at(json!([row(v, "a", "s1")])), vec![None]);
        // As validation would store them: a link ID in upper case, populated or not, a date
        // in another form and `1.0` for `1` still match; another text in the row and a wrong guess at
        // `secret` don't count.
        let mut b = row(v, "b", "guess");
        b["author"] = json!({"id": author.to_uppercase(), "name": "A"});
        b["when"] = json!("2026-01-01T00:00:00+00:00");
        b["rank"] = json!(1.0);
        b["other"] = doc("edited");
        assert_eq!(at(json!([b.clone()])), vec![Some("rows.1.copy".into())]);
        b["secret"] = json!("s2");
        assert_eq!(at(json!([b])), vec![Some("rows.1.copy".into())]);
    }

    #[test]
    fn relations_name_their_schema_position() {
        let up = |name: &str| json!({"name": name, "type": "upload", "relationTo": "media"});
        let doc_block = json!({"slug": "doc", "fields": [up("file")]});
        let f = fields(json!([
            {"name": "rows", "type": "array", "fields": [
                {"name": "blockType", "type": "text"},
                up("a"),
                {"name": "x", "type": "group", "fields": [up("a")]},
                {"name": "nested", "type": "array", "fields": [up("a")]},
                {"name": "parts", "type": "blocks", "blocks": [doc_block]}
            ]},
            {"name": "layout", "type": "blocks", "blocks": [doc_block]},
            // A collection may share a block type's slug: `doc` is both here.
            {"name": "body", "type": "richText", "relationTo": ["media", "doc"], "blocks": [doc_block],
             "upload": {"collections": {"doc": {"fields": [up("file")]}}}},
            {"name": "attachments", "type": "upload", "relationTo": "media", "hasMany": true},
            {"type": "tabs", "tabs": [{"name": "seo", "label": "SEO", "fields": [up("image")]}]}
        ]));
        let id = "0199d5c4-0000-7000-8000-00000000000a";
        let body = json!({"type": "doc", "content": [
            {"type": "relationship", "attrs": {"relationTo": "media", "value": id}},
            {"type": "block", "attrs": {"blockType": "doc", "fields": {"file": id}}},
            {"type": "upload", "attrs": {"relationTo": "doc", "value": id, "fields": {"file": id}}}
        ]});
        let doc = ok(
            &f,
            json!({
                "rows": [{
                    "blockType": "x", "a": id, "x": {"a": id}, "nested": [{"a": id}],
                    "parts": [{"blockType": "doc", "file": id}]
                }],
                "layout": [{"blockType": "doc", "file": id}],
                "body": body,
                "attachments": [id, id],
                "seo": {"image": id}
            }),
        );
        let keys: Vec<String> = relations(&f, &doc).into_iter().map(|r| r.field).collect();
        // A row's own `blockType` text field doesn't make it a block row. An upload node is
        // one of its text's links; its fields sit under `@` and its collection, which no
        // block slug can name.
        assert_eq!(
            keys,
            [
                "rows.[].a",
                "rows.[].x.a",
                "rows.[].nested.[].a",
                "rows.[].parts.doc.file",
                "layout.doc.file",
                "body",
                "body.doc.file",
                "body",
                "body.@doc.file",
                "attachments",
                "attachments",
                "seo.image",
            ]
        );
    }

    #[test]
    fn normalize_date_time_pads_to_milliseconds() {
        assert_eq!(
            normalize_date_time("2026-10-12T09:30:00+02:00").as_deref(),
            Some("2026-10-12T07:30:00.000Z")
        );
        assert_eq!(
            normalize_date_time("2026-10-12T07:30:00.123456Z").as_deref(),
            Some("2026-10-12T07:30:00.123Z")
        );
        assert_eq!(normalize_date_time("yesterday"), None);
    }

    #[test]
    fn normalize_timestamp_keeps_microseconds_and_drops_the_rest() {
        assert_eq!(
            normalize_timestamp("2026-11-09T03:29:04.052529123+02:00").as_deref(),
            Some("2026-11-09T01:29:04.052529Z")
        );
        assert_eq!(
            normalize_timestamp("2026-11-09T01:29:04Z").as_deref(),
            Some("2026-11-09T01:29:04Z")
        );
        assert_eq!(normalize_timestamp("9999-12-31T23:00:00-02:00"), None);
        assert_eq!(normalize_timestamp("yesterday"), None);
    }

    #[test]
    fn date_times_outside_years_0_to_9999_are_rejected_not_panics() {
        assert_eq!(normalize_date_time("9999-12-31T23:00:00-02:00"), None);
        assert_eq!(normalize_date_time("0000-01-01T00:00:00+01:00"), None);
        let f = fields(json!([{"name": "at", "type": "date"}]));
        assert_eq!(
            errs(&f, json!({"at": "9999-12-31T23:00:00-02:00"})),
            vec![e("at", "expected a date-time like 2026-10-12T09:30:00Z")]
        );
    }
    #[test]
    fn labelled_options_validate_by_value() {
        let f = fields(json!([
            {"name": "status", "type": "select", "options": [{"label": "Ready to go", "value": "ready"}]},
            {"name": "size", "type": "radio", "options": ["s", "l"]},
            {"name": "snippet", "type": "code"},
            {"name": "intro", "type": "textarea", "minLength": 3}
        ]));
        ok(
            &f,
            json!({"status": "ready", "size": "l", "snippet": "fn main() {}", "intro": "abc"}),
        );
        assert_eq!(
            errs(&f, json!({"status": "Ready to go"})),
            vec![e("status", "expected one of: ready")]
        );
        assert_eq!(
            errs(&f, json!({"size": "m"})),
            vec![e("size", "expected one of: s, l")]
        );
        assert_eq!(
            errs(&f, json!({"snippet": 1})),
            vec![e("snippet", "expected text")]
        );
        assert_eq!(
            errs(&f, json!({"intro": "ab"})),
            vec![e("intro", "must be at least 3 characters")]
        );
    }
    #[test]
    fn has_many_text_and_numbers_validate_each_value() {
        let f = fields(json!([
            {"name": "tags", "type": "text", "hasMany": true, "maxLength": 5, "maxRows": 2},
            {"name": "scores", "type": "number", "hasMany": true, "integer": true, "minRows": 1}
        ]));
        ok(&f, json!({"tags": ["a", "b"], "scores": [1, 2, 3]}));
        assert_eq!(
            errs(&f, json!({"tags": "a"})),
            vec![e("tags", "expected a list")]
        );
        assert_eq!(
            errs(&f, json!({"tags": ["ok", "toolong"]})),
            vec![e("tags.1", "must be at most 5 characters")]
        );
        assert_eq!(
            errs(&f, json!({"tags": ["a", "b", "c"]})),
            vec![e("tags", "must have at most 2 rows")]
        );
        assert_eq!(
            errs(&f, json!({"scores": []})),
            vec![e("scores", "must have at least 1 row")]
        );
        assert_eq!(
            errs(&f, json!({"scores": [1.5]})),
            vec![e("scores.0", "expected a whole number")]
        );
    }
    #[test]
    fn layout_fields_validate_as_flat_data() {
        let f = fields(json!([
            {"type": "row", "fields": [{"name": "title", "type": "text", "required": true}]},
            {"type": "tabs", "tabs": [
                {"label": "A", "fields": [{"name": "body", "type": "textarea"}]},
                {"name": "meta", "label": "B", "fields": [{"name": "author", "type": "relationship", "relationTo": "authors"}]}
            ]}
        ]));
        let id = "0199d5c4-0000-7000-8000-00000000000a";
        let doc = ok(
            &f,
            json!({"title": "T", "body": "B", "meta": {"author": id}}),
        );
        assert_eq!(relations(&f, &doc)[0].path, "meta.author");
        assert_eq!(
            errs(&f, json!({"body": "B"})),
            vec![e("title", "is required")]
        );
        assert_eq!(
            errs(&f, json!({"title": "T", "row": {}})),
            vec![e("row", "unknown field")]
        );
    }
    #[test]
    fn polymorphic_links_validate_and_are_found() {
        let f = fields(json!([
            {"name": "link", "type": "relationship", "relationTo": ["posts", "pages"]},
            {"name": "more", "type": "relationship", "relationTo": ["posts", "pages"], "hasMany": true}
        ]));
        let a = "0199D5C4-0000-7000-8000-00000000000A";
        let doc = ok(
            &f,
            json!({
                "link": {"relationTo": "pages", "value": a},
                "more": [{"relationTo": "posts", "value": a}]
            }),
        );
        assert_eq!(
            doc["link"]["value"],
            a.to_lowercase(),
            "IDs inside links are canonical"
        );
        let found: Vec<(String, String)> = relations(&f, &doc)
            .into_iter()
            .map(|r| (r.path, r.relation_to))
            .collect();
        assert_eq!(
            found,
            [
                ("link".to_owned(), "pages".to_owned()),
                ("more.0".to_owned(), "posts".to_owned())
            ]
        );

        let one = "expected a link like {\"relationTo\": \"<collection>\", \"value\": \"<document ID>\"} to one of: posts, pages";
        for bad in [
            json!(a),
            json!({"relationTo": "authors", "value": a}),
            json!({"relationTo": "pages", "value": "x"}),
            json!({"relationTo": "pages", "value": a, "extra": 1}),
        ] {
            assert_eq!(
                errs(&f, json!({"link": bad})),
                vec![e("link", one)],
                "{bad}"
            );
        }

        let mut doc = doc;
        map_relations(&f, &mut doc, &mut |_, id| {
            Some(json!({"id": id, "title": "T"}))
        });
        assert_eq!(doc["link"]["relationTo"], "pages");
        assert_eq!(doc["link"]["value"]["title"], "T");
        assert_eq!(doc["more"][0]["value"]["title"], "T");
    }
    #[test]
    fn points_are_longitude_latitude_pairs() {
        let f = fields(json!([{"name": "where", "type": "point"}]));
        ok(&f, json!({"where": [-0.1276, 51.5072]}));
        let message = "expected [longitude, latitude], like [-0.1276, 51.5072]";
        for bad in [
            json!([0]),
            json!([181, 0]),
            json!([0, 91]),
            json!(["0", "0"]),
            json!({"lng": 0, "lat": 0}),
        ] {
            assert_eq!(
                errs(&f, json!({"where": bad})),
                vec![e("where", message)],
                "{bad}"
            );
        }
    }

    fn update(fields: &[Field], existing: Value, patch: Value) -> Value {
        let Value::Object(existing) = existing else {
            panic!("existing must be an object")
        };
        Value::Object(validate_document(fields, &patch, Some(&existing)).expect("should be valid"))
    }

    fn page_fields() -> Vec<Field> {
        fields(json!([
            {"name": "seo", "type": "group", "fields": [
                {"name": "title", "type": "text"},
                {"name": "description", "type": "text"}
            ]},
            {"name": "tags", "type": "text", "hasMany": true},
            {"name": "links", "type": "array", "fields": [
                {"name": "label", "type": "text"},
                {"name": "url", "type": "url"}
            ]},
            {"name": "meta", "type": "json"}
        ]))
    }

    #[test]
    fn update_merges_groups_and_replaces_lists() {
        let f = page_fields();
        assert_eq!(
            update(
                &f,
                json!({"seo": {"title": "a", "description": "d"}, "tags": ["a", "b"]}),
                json!({"seo": {"title": "x"}, "tags": ["c"]})
            ),
            json!({"seo": {"title": "x", "description": "d"}, "tags": ["c"]})
        );
    }

    #[test]
    fn null_clears_a_field_at_any_depth() {
        let f = page_fields();
        assert_eq!(
            update(
                &f,
                json!({"seo": {"title": "a", "description": "d"}}),
                json!({"seo": {"description": null}})
            ),
            json!({"seo": {"title": "a"}})
        );
        assert_eq!(
            Value::Object(ok(
                &f,
                json!({"seo": {"title": "t", "description": null},
                       "links": [{"label": null, "url": "https://example.com"}]})
            )),
            json!({"seo": {"title": "t"}, "links": [{"url": "https://example.com"}]})
        );
    }

    #[test]
    fn nulls_inside_json_fields_are_kept() {
        let f = page_fields();
        assert_eq!(
            Value::Object(ok(&f, json!({"meta": {"a": null}}))),
            json!({"meta": {"a": null}})
        );
        assert_eq!(
            update(
                &f,
                json!({"meta": {"a": 1, "b": 2}}),
                json!({"meta": {"a": null}})
            ),
            json!({"meta": {"a": null}}),
            "json values are replaced, not merged"
        );
    }

    #[test]
    fn defaults_fill_groups_and_rows() {
        let f = fields(json!([
            {"name": "seo", "type": "group", "fields": [
                {"name": "index", "type": "boolean", "default": true},
                {"name": "title", "type": "text"}
            ]},
            {"name": "links", "type": "array", "fields": [
                {"name": "label", "type": "text"},
                {"name": "external", "type": "boolean", "default": false}
            ]}
        ]));
        assert_eq!(
            Value::Object(ok(&f, json!({"links": [{"label": "a"}]}))),
            json!({"seo": {"index": true}, "links": [{"label": "a", "external": false}]})
        );
        assert_eq!(
            update(
                &f,
                json!({"seo": {"title": "t"}, "links": []}),
                json!({"links": [{"label": "b"}]})
            ),
            json!({"seo": {"title": "t"}, "links": [{"label": "b", "external": false}]}),
            "rows sent in an update get their defaults; groups keep what's stored"
        );
    }

    #[test]
    fn required_lists_reject_empty() {
        let f = fields(json!([
            {"name": "tags", "type": "text", "hasMany": true, "required": true},
            {"name": "related", "type": "relationship", "relationTo": "posts", "hasMany": true, "required": true},
            {"name": "colours", "type": "select", "options": ["red"], "multiple": true, "required": true},
            {"name": "rows", "type": "array", "required": true, "fields": [{"name": "x", "type": "text"}]}
        ]));
        assert_eq!(
            errs(
                &f,
                json!({"tags": [], "related": [], "colours": [], "rows": []})
            ),
            vec![
                e("tags", "is required"),
                e("related", "is required"),
                e("colours", "is required"),
                e("rows", "is required"),
            ]
        );
    }

    #[test]
    fn date_times_keep_milliseconds_consistently() {
        // Stored values and filter values go through the same function, so they always agree.
        let stored = normalize_date_time("2026-10-12T09:30:00.123456Z").unwrap();
        assert_eq!(stored, "2026-10-12T09:30:00.123Z");
        assert_eq!(
            normalize_date_time("2026-10-12T11:30:00.123999+02:00").as_deref(),
            Some(stored.as_str())
        );
    }

    fn block_fields() -> Vec<Field> {
        fields(json!([
            {"name": "layout", "type": "blocks", "minRows": 1, "maxRows": 3, "blocks": [
                {"slug": "hero", "fields": [
                    {"name": "heading", "type": "text", "required": true},
                    {"type": "row", "fields": [{"name": "dark", "type": "boolean", "default": false}]}
                ]},
                {"slug": "quote", "fields": [
                    {"name": "text", "type": "textarea", "default": "…"},
                    {"name": "author", "type": "relationship", "relationTo": "authors"}
                ]}
            ]}
        ]))
    }

    /// `adopt_ids`: the brief's test names, under one the `adopt` filter finds.
    mod adopt {
        use super::*;

        /// The ids `adopt_ids` leaves on the rows of `list` in `input`.
        fn ids_after_adopting(f: &[Field], sent: Value, stored: Value, list: &str) -> Vec<Value> {
            let (Value::Object(mut sent), Value::Object(stored)) = (sent, stored) else {
                panic!("objects")
            };
            adopt_ids(f, &mut sent, &stored);
            let rows = sent[list].as_array().unwrap();
            rows.iter()
                .map(|r| r.get("id").cloned().unwrap_or(Value::Null))
                .collect()
        }

        #[test]
        fn rows_without_ids_take_the_stored_ones_by_position() {
            let f = fields(json!([{"name": "layout", "type": "blocks", "blocks": [
                {"slug": "hero", "fields": [{"name": "x", "type": "number"}]}
            ]}]));
            let stored = json!({"layout": [
                {"id": "a", "blockType": "hero", "x": 1},
                {"id": "b", "blockType": "hero", "x": 2}
            ]});
            let sent = json!({"layout": [
                {"blockType": "hero", "x": 1},
                {"blockType": "hero", "x": 2},
                {"blockType": "hero", "x": 3}
            ]});
            assert_eq!(
                ids_after_adopting(&f, sent, stored, "layout"),
                [json!("a"), json!("b"), Value::Null],
                "a row past the stored list keeps none: validation gives it one"
            );
        }

        #[test]
        fn array_rows_are_left_as_sent() {
            // An array row has no id of its own: an `id` in it is a field like any other,
            // and one left out is a change.
            let f = fields(json!([{"name": "rows", "type": "array", "fields": [
                {"name": "id", "type": "text"},
                {"name": "x", "type": "number"}
            ]}]));
            let stored = obj(json!({"rows": [{"id": "a", "x": 1}, {"id": "b", "x": 2}]}));
            let mut sent = obj(json!({"rows": [{"x": 1}, {"x": 2}]}));
            adopt_ids(&f, &mut sent, &stored);
            assert_eq!(sent["rows"], json!([{"x": 1}, {"x": 2}]));
        }

        #[test]
        fn a_block_inserted_first_takes_the_old_first_id() {
            let f = block_fields();
            let stored = json!({"layout": [{"id": "a", "blockType": "hero", "heading": "A"}]});
            let sent = json!({"layout": [
                {"blockType": "quote"},
                {"blockType": "hero", "heading": "A"}
            ]});
            assert_eq!(
                ids_after_adopting(&f, sent, stored, "layout"),
                [json!("a"), Value::Null]
            );
        }

        #[test]
        fn rich_text_block_nodes_adopt_ids() {
            let f = fields(json!([
                {"name": "body", "type": "richText", "blocks": [
                    {"slug": "note", "fields": [
                        {"name": "rows", "type": "blocks", "blocks": [
                            {"slug": "row", "fields": [{"name": "x", "type": "number"}]}
                        ]}
                    ]}
                ]}
            ]));
            let node = |attrs: Value| {
                json!({"type": "doc", "content": [
                    {"type": "paragraph", "content": [{"type": "text", "text": "hi"}]},
                    {"type": "block", "attrs": attrs}
                ]})
            };
            let stored = json!({"body": node(json!(
                {"id": "a", "blockType": "note", "fields": {"rows": [{"id": "r", "blockType": "row", "x": 1}]}}
            ))});
            let Value::Object(stored) = stored else {
                unreachable!()
            };
            let Value::Object(mut sent) = json!({"body": node(json!(
                {"blockType": "note", "fields": {"rows": [{"blockType": "row", "x": 1}]}}
            ))}) else {
                unreachable!()
            };
            adopt_ids(&f, &mut sent, &stored);
            assert_eq!(
                sent, stored,
                "the node and the rows in its fields adopt theirs"
            );
        }

        const A: &str = "0199d5c4-0000-7000-8000-0000000000aa";
        const B: &str = "0199d5c4-0000-7000-8000-0000000000bb";

        fn obj(v: Value) -> Map<String, Value> {
            let Value::Object(m) = v else {
                panic!("object")
            };
            m
        }

        #[test]
        fn an_id_sent_later_in_the_list_is_not_adopted_twice() {
            let f = block_fields();
            let stored = obj(json!({"layout": [{"id": A, "blockType": "hero", "heading": "A"}]}));
            let mut sent = obj(json!({"layout": [
                {"blockType": "quote"},
                {"id": A.to_uppercase(), "blockType": "hero", "heading": "A"}
            ]}));
            adopt_ids(&f, &mut sent, &stored);
            let rows = sent["layout"].as_array().unwrap();
            assert!(
                rows[0].get("id").is_none(),
                "compared as UUIDs, whatever the case"
            );
            assert_eq!(rows[1]["id"], A.to_uppercase());
            ok(&f, Value::Object(sent));
        }

        #[test]
        fn a_block_node_id_sent_anywhere_in_the_doc_is_not_adopted_twice() {
            let f = fields(json!([{"name": "body", "type": "richText", "blocks": [
                {"slug": "note", "fields": []}
            ]}]));
            let block = |id: Option<&str>| match id {
                Some(id) => json!({"type": "block", "attrs":
                    {"id": id, "blockType": "note", "fields": {}}}),
                None => json!({"type": "block", "attrs": {"blockType": "note", "fields": {}}}),
            };
            let stored = obj(json!({"body": {"type": "doc", "content": [block(Some(A))]}}));
            let mut sent = obj(json!({"body": {"type": "doc", "content": [
                block(None),
                {"type": "blockquote", "content": [block(Some(A))]}
            ]}}));
            adopt_ids(&f, &mut sent, &stored);
            assert!(sent["body"]["content"][0]["attrs"].get("id").is_none());
            assert_eq!(sent["body"]["content"][1]["content"][0]["attrs"]["id"], A);
            ok(&f, Value::Object(sent));
        }

        #[test]
        fn a_node_moved_out_of_a_block_is_not_adopted_inside_it_again() {
            let f = fields(json!([{"name": "body", "type": "richText", "blocks": [
                {"slug": "leaf", "fields": []},
                {"slug": "box", "fields": [{"name": "inner", "type": "richText", "blocks": [
                    {"slug": "leaf", "fields": []}
                ]}]}
            ]}]));
            let leaf = |id: Option<&str>| {
                let mut attrs = json!({"blockType": "leaf", "fields": {}});
                if let Some(id) = id {
                    attrs["id"] = id.into();
                }
                json!({"type": "block", "attrs": attrs})
            };
            let boxed = |id: Option<&str>, inner: Value| {
                let mut attrs = json!({"blockType": "box", "fields": {"inner":
                    {"type": "doc", "content": [inner]}}});
                if let Some(id) = id {
                    attrs["id"] = id.into();
                }
                json!({"type": "block", "attrs": attrs})
            };
            let stored = obj(json!({"body": {"type": "doc", "content": [
                boxed(Some(A), leaf(Some(B)))
            ]}}));
            // B moved out with its id, and a new leaf without one where it was.
            let mut sent = obj(json!({"body": {"type": "doc", "content": [
                boxed(None, leaf(None)),
                leaf(Some(B))
            ]}}));
            adopt_ids(&f, &mut sent, &stored);
            let content = &sent["body"]["content"];
            assert_eq!(content[0]["attrs"]["id"], A);
            assert!(
                content[0]["attrs"]["fields"]["inner"]["content"][0]["attrs"]
                    .get("id")
                    .is_none(),
                "{content}"
            );
            ok(&f, Value::Object(sent));
        }

        #[test]
        fn block_rows_nested_in_block_rows_adopt_ids() {
            let f = fields(json!([{"name": "layout", "type": "blocks", "blocks": [
                {"slug": "section", "fields": [{"name": "inner", "type": "blocks", "blocks": [
                    {"slug": "hero", "fields": [{"name": "heading", "type": "text"}]}
                ]}]}
            ]}]));
            let stored = obj(
                json!({"layout": [{"id": A, "blockType": "section", "inner": [
                    {"id": B, "blockType": "hero", "heading": "x"}
                ]}]}),
            );
            let mut sent = obj(json!({"layout": [{"blockType": "section", "inner": [
                {"blockType": "hero", "heading": "x"}
            ]}]}));
            adopt_ids(&f, &mut sent, &stored);
            assert_eq!(sent, stored);
        }

        #[test]
        fn rows_in_a_named_tab_adopt_ids() {
            let f = fields(
                json!([{"type": "tabs", "tabs": [{"name": "seo", "label": "SEO",
                "fields": [{"name": "rows", "type": "blocks", "blocks": [
                    {"slug": "row", "fields": [{"name": "x", "type": "number"}]}
                ]}]}]}]),
            );
            let stored = obj(json!({"seo": {"rows": [{"id": A, "blockType": "row", "x": 1}]}}));
            let mut sent = obj(json!({"seo": {"rows": [{"blockType": "row", "x": 1}]}}));
            adopt_ids(&f, &mut sent, &stored);
            assert_eq!(sent, stored);
        }

        #[test]
        fn upload_nodes_take_no_position_and_nested_block_nodes_count() {
            let f = fields(json!([{"name": "body", "type": "richText", "blocks": [
                {"slug": "note", "fields": []}
            ]}]));
            let upload = json!({"type": "upload", "attrs": {"relationTo": "media", "value": B}});
            let doc = |a: Value, b: Value| {
                json!({"body": {"type": "doc", "content": [
                    {"type": "blockquote", "content": [{"type": "block", "attrs": a}]},
                    upload,
                    {"type": "blockquote", "content": [
                        {"type": "blockquote", "content": [{"type": "block", "attrs": b}]}
                    ]}
                ]}})
            };
            let note = |id: Option<&str>| match id {
                Some(id) => json!({"id": id, "blockType": "note", "fields": {}}),
                None => json!({"blockType": "note", "fields": {}}),
            };
            let stored = obj(json!({"body": {"type": "doc", "content": [
                upload,
                {"type": "block", "attrs": note(Some(A))},
                {"type": "block", "attrs": note(Some(B))}
            ]}}));
            let mut sent = obj(doc(note(None), note(None)));
            adopt_ids(&f, &mut sent, &stored);
            assert_eq!(sent, obj(doc(note(Some(A)), note(Some(B)))));
        }

        #[test]
        fn a_stored_id_that_is_not_a_string_is_not_copied() {
            let f = fields(json!([{"name": "rows", "type": "blocks", "blocks": [
                {"slug": "row", "fields": []}
            ]}]));
            let stored = obj(json!({"rows": [{"id": 7, "blockType": "row"}]}));
            let mut sent = obj(json!({"rows": [{"blockType": "row"}]}));
            adopt_ids(&f, &mut sent, &stored);
            assert_eq!(sent["rows"], json!([{"blockType": "row"}]));
        }

        #[test]
        fn sent_ids_are_kept() {
            let f = fields(json!([{"name": "seo", "type": "group", "fields": [
                {"name": "rows", "type": "blocks", "blocks": [{"slug": "row", "fields": []}]}
            ]}]));
            let stored = obj(json!({"seo": {"rows": [{"id": "a"}, {"id": "b"}, {"id": "c"}]}}));
            let mut sent = obj(json!({"seo": {"rows": [{"id": "z"}, {"id": null}, {"id": 7}]}}));
            adopt_ids(&f, &mut sent, &stored);
            assert_eq!(
                sent["seo"]["rows"],
                json!([{"id": "z"}, {"id": null}, {"id": 7}]),
                "a present id stays as sent, even null, for validation to judge"
            );
        }
    }

    #[test]
    fn block_rows_validate_against_their_type() {
        let f = block_fields();
        let id = "0199D5C4-0000-7000-8000-0000000000AA";
        let doc = ok(
            &f,
            json!({"layout": [
                {"blockType": "hero", "heading": "Hi", "id": id},
                {"blockType": "quote", "author": null}
            ]}),
        );
        let rows = doc["layout"].as_array().unwrap();
        assert_eq!(
            rows[0],
            json!({"id": id.to_lowercase(), "blockType": "hero", "heading": "Hi", "dark": false}),
            "an existing id is kept; defaults follow the block type"
        );
        let new_id = rows[1]["id"].as_str().expect("new rows get an id");
        assert!(Uuid::try_parse(new_id).is_ok());
        assert_eq!(rows[1]["text"], "…");
        assert!(rows[1].get("dark").is_none() && rows[1].get("author").is_none());

        assert_eq!(
            errs(
                &f,
                json!({"layout": [
                    {"blockType": "hero"},
                    {"blockType": "quote", "heading": "x"},
                    {"blockType": "nope"},
                    {"heading": "x"},
                    "row"
                ]})
            ),
            vec![
                e("layout", "must have at most 3 rows"),
                e("layout.0.heading", "is required"),
                e("layout.1.heading", "unknown field"),
                e("layout.2.blockType", "expected one of: hero, quote"),
                e("layout.3.blockType", "is required"),
                e("layout.4", "expected an object"),
            ]
        );
        assert_eq!(
            errs(&f, json!({"layout": []})),
            vec![e("layout", "must have at least 1 row")]
        );
        assert_eq!(
            errs(&f, json!({"layout": {"blockType": "hero"}})),
            vec![e("layout", "expected a list")]
        );
        assert_eq!(
            errs(
                &f,
                json!({"layout": [{"blockType": "hero", "heading": "x", "id": "nope"}]})
            ),
            vec![e("layout.0.id", "expected a row ID")]
        );
        let lower = "0199d5c4-0000-7000-8000-0000000000bb";
        for twin in [lower, &lower.to_uppercase()] {
            assert_eq!(
                errs(
                    &f,
                    json!({"layout": [
                        {"blockType": "hero", "heading": "a", "id": lower},
                        {"blockType": "quote", "id": twin}
                    ]})
                ),
                vec![e("layout.1.id", "this row ID is used twice")],
                "{twin}"
            );
        }

        // An update replaces the list whole: rows sent with their id keep it.
        let existing = Value::Object(doc.clone());
        let updated = update(
            &f,
            existing,
            json!({"layout": [rows[1].clone(), {"blockType": "hero", "heading": "New"}]}),
        );
        assert_eq!(updated["layout"][0]["id"], new_id);
        assert_eq!(updated["layout"][1]["dark"], false);
        assert_ne!(updated["layout"][1]["id"], new_id);
        assert!(updated["layout"][1]["id"].is_string());

        let required = fields(
            json!([{"name": "layout", "type": "blocks", "required": true,
            "blocks": [{"slug": "hero", "fields": []}]}]),
        );
        assert_eq!(
            errs(&required, json!({"layout": []})),
            vec![e("layout", "is required")]
        );
    }

    #[test]
    fn relationships_inside_blocks_are_relations() {
        let f = block_fields();
        let b = "0199d5c4-0000-7000-8000-00000000000b";
        let mut doc = ok(
            &f,
            json!({"layout": [
                {"blockType": "hero", "heading": "Hi"},
                {"blockType": "quote", "author": b}
            ]}),
        );
        let found: Vec<(String, String, String)> = relations(&f, &doc)
            .into_iter()
            .map(|r| (r.path, r.relation_to, r.id.to_string()))
            .collect();
        assert_eq!(
            found,
            [("layout.1.author".into(), "authors".into(), b.into())]
        );
        map_relations(&f, &mut doc, &mut |path, id| {
            assert_eq!(path, "layout.1.author");
            Some(json!({"id": id, "name": "Bee"}))
        });
        assert_eq!(doc["layout"][1]["author"]["name"], "Bee");
    }

    #[test]
    fn nested_blocks_follow_their_own_types() {
        let f = fields(json!([{"name": "layout", "type": "blocks", "blocks": [
            {"slug": "section", "fields": [{"name": "items", "type": "blocks", "blocks": [
                {"slug": "card", "fields": [
                    {"name": "title", "type": "text", "required": true},
                    {"name": "author", "type": "relationship", "relationTo": "authors"},
                    {"name": "tone", "type": "text", "default": "plain"}
                ]},
                {"slug": "rule", "fields": []}
            ]}]}
        ]}]));
        let b = "0199d5c4-0000-7000-8000-00000000000b";
        let mut doc = ok(
            &f,
            json!({"layout": [{"blockType": "section", "items": [
                {"blockType": "rule"},
                {"blockType": "card", "title": "T", "author": b}
            ]}]}),
        );
        let card = doc["layout"][0]["items"][1].clone();
        assert_eq!(
            card["tone"], "plain",
            "inner defaults follow the inner type"
        );
        assert!(card["id"].is_string() && doc["layout"][0]["id"].is_string());
        assert!(doc["layout"][0]["items"][0].get("tone").is_none());

        assert_eq!(
            errs(
                &f,
                json!({"layout": [{"blockType": "section", "items": [
                    {"blockType": "card"}, {"blockType": "rule", "title": "x"}, {"blockType": "section"}
                ]}]})
            ),
            vec![
                e("layout.0.items.0.title", "is required"),
                e("layout.0.items.1.title", "unknown field"),
                e("layout.0.items.2.blockType", "expected one of: card, rule"),
            ]
        );

        let found: Vec<String> = relations(&f, &doc).into_iter().map(|r| r.path).collect();
        assert_eq!(found, ["layout.0.items.1.author"]);
        map_relations(&f, &mut doc, &mut |_, id| {
            Some(json!({"id": id, "name": "Bee"}))
        });
        assert_eq!(doc["layout"][0]["items"][1]["author"]["name"], "Bee");

        let params = crate::query::parse_query("select[layout][items][title]=true").unwrap();
        let select = crate::select::parse_select(&f, false, &params["select"], "select").unwrap();
        let mut shaped = doc.clone();
        crate::select::project(&select, &mut shaped);
        let rows = &shaped["layout"][0];
        assert_eq!(rows["blockType"], "section");
        assert_eq!(
            rows["items"][1],
            json!({"id": card["id"], "blockType": "card", "title": "T"})
        );
    }

    #[test]
    fn groups_new_to_a_document_get_their_defaults() {
        let f = fields(json!([
            {"name": "seo", "type": "group", "fields": [
                {"name": "index", "type": "boolean", "default": true},
                {"name": "title", "type": "text"}
            ]},
            {"name": "card", "type": "group", "default": {"a": "x"}, "fields": [
                {"name": "a", "type": "text"},
                {"name": "b", "type": "text", "default": "bd"}
            ]}
        ]));
        assert_eq!(
            update(&f, json!({}), json!({"seo": {"title": "new"}})),
            json!({"seo": {"title": "new", "index": true}}),
            "a group the update creates is as new as a row"
        );
        assert_eq!(
            Value::Object(ok(&f, json!({}))),
            json!({"seo": {"index": true}, "card": {"a": "x", "b": "bd"}}),
            "a group's own default still gets its children's defaults"
        );
    }

    #[test]
    fn rich_texts_are_found_wherever_they_sit() {
        let rt = |name: &str| {
            json!({"name": name, "type": "richText", "blocks": [
                {"slug": "box", "fields": [{"name": "inner", "type": "richText"}]}
            ]})
        };
        let f = fields(json!([
            rt("body"),
            {"type": "row", "fields": [rt("aside")]},
            {"name": "seo", "type": "group", "fields": [rt("note")]},
            {"name": "rows", "type": "array", "fields": [rt("cell")]},
            {"name": "layout", "type": "blocks", "blocks": [{"slug": "text", "fields": [rt("copy")]}]},
            rt("empty")
        ]));
        let doc = |s: &str| json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": s}]}]});
        let boxed = json!({"type": "doc", "content": [
            {"type": "block", "attrs": {"blockType": "box", "fields": {"inner": doc("inner")}}}
        ]});
        let mut d = json!({
            "body": boxed, "aside": doc("aside"), "seo": {"note": doc("note")},
            "rows": [{"id": "r", "cell": doc("cell")}],
            "layout": [{"id": "l", "blockType": "text", "copy": doc("copy")}],
            "empty": null
        });
        let mut seen = Vec::new();
        rich_texts_mut(&f, d.as_object_mut().unwrap(), &mut |path, _, text| {
            seen.push(path.to_owned());
            *text = json!("done");
        });
        // Rich text inside a block node is part of the text that holds it.
        assert_eq!(
            seen,
            ["body", "aside", "seo.note", "rows.0.cell", "layout.0.copy"]
        );
        assert_eq!(
            d,
            json!({"body": "done", "aside": "done", "seo": {"note": "done"},
                "rows": [{"id": "r", "cell": "done"}],
                "layout": [{"id": "l", "blockType": "text", "copy": "done"}], "empty": null})
        );
    }
}
