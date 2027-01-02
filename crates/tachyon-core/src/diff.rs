//! What changes between two versions of a collection's schema, and how stored documents
//! are reshaped to match.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::schema::{
    BLOCK_ROW_KEYS, BlockDef, CollectionSchema, Field, FieldKind, RelationTo, SchemaError,
    data_fields,
};
use crate::uploads::Upload;

/// Field renames: old dotted path to new name, such as `{"seo.title": "headline"}`. A path
/// into a `blocks` field names the block type: `{"layout.hero.heading": "title"}`.
pub type Renames = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Change {
    Added {
        path: String,
        kind: &'static str,
    },
    Removed {
        path: String,
        kind: &'static str,
    },
    Renamed {
        from: String,
        to: String,
    },
    TypeChanged {
        path: String,
        from: &'static str,
        to: &'static str,
    },
    OptionsChanged {
        path: String,
    },
    /// Only the admin layout moved (rows, collapsibles, tabs); stored data is untouched.
    LayoutChanged,
    /// A collection-wide option such as `defaultPopulate` changed; stored data is untouched.
    CollectionOptionsChanged,
    /// Where the admin previews documents (`admin`) changed; stored data is untouched.
    AdminChanged,
    /// Where a document lives on the site (`url`) changed; stored data is untouched.
    UrlChanged,
    /// `versions` changed: drafts off or on, and how many versions each document keeps
    /// (0 when versions are off, as well as when every one is kept; see `versioned`).
    VersionsChanged {
        drafts: (bool, bool),
        max_versions: (u32, u32),
    },
    /// An upload collection's files change: what its sizes are made with (`sizes`: its
    /// `imageSizes`, `withMetadata` or `constructorOptions.limitInputPixels`), whether it
    /// has a focal point, or it stops holding files (`removed`). Any but the last makes
    /// every file's sizes again. Options that only shape the original at upload don't:
    /// sizes are made from the original as stored.
    UploadChanged {
        sizes: bool,
        focal_point: bool,
        removed: bool,
    },
    /// A virtual field went. It stored nothing, so nothing is lost.
    VirtualRemoved {
        path: String,
    },
    /// A relationship's targets widened without losing any (one collection to several that
    /// include it); existing links are kept and reshaped.
    Relinked {
        path: String,
        from: String,
        to: String,
    },
    /// A relationship's targets changed so that some links can't be kept; those are cleared,
    /// the rest are reshaped.
    Retargeted {
        path: String,
        from: String,
        to: String,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SchemaDiff {
    pub changes: Vec<Change>,
    /// How each relationship whose targets changed must be converted. Internal to applying
    /// the change, so not serialised.
    #[serde(skip)]
    pub links: Vec<LinkChange>,
}

/// A relationship (at a path in the new schema) whose allowed targets changed.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkChange {
    pub path: String,
    pub from: RelationTo,
    pub to: RelationTo,
    /// Whether the field held a list of links before, and holds one after.
    pub from_many: bool,
    pub to_many: bool,
}

impl SchemaDiff {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Removing or retyping a field can lose data.
    pub fn is_destructive(&self) -> bool {
        self.changes.iter().any(|c| {
            matches!(
                c,
                Change::Removed { .. } | Change::TypeChanged { .. } | Change::Retargeted { .. }
            )
        })
    }
}

fn invalid(message: String) -> SchemaError {
    SchemaError::InvalidChange(message)
}

pub fn diff(
    old: &CollectionSchema,
    new: &CollectionSchema,
    renames: &Renames,
) -> Result<SchemaDiff, SchemaError> {
    if old.slug != new.slug {
        return Err(invalid("renaming a collection isn't supported yet".into()));
    }
    if old.kind != new.kind {
        return Err(invalid(format!(
            "a {} can't become a {}",
            old.kind.as_str(),
            new.kind.as_str()
        )));
    }
    // Compare what's stored, not how the admin arranges it.
    let (old_data, new_data) = (old.data(), new.data());
    for from in renames.keys() {
        if field_at(old_data, from).is_none() {
            return Err(invalid(format!(
                "can't rename `{from}`: there's no such field"
            )));
        }
    }
    let mut changes = Vec::new();
    let mut links = Vec::new();
    compare(
        old_data,
        new_data,
        "",
        "",
        renames,
        &mut changes,
        &mut links,
    )?;
    // Block types' labels compared as named, as the schema's own are below.
    if changes.is_empty() && old.canonical().fields != new.canonical().fields {
        changes.push(Change::LayoutChanged);
    }
    let upload = upload_change(old.uploads(), new.uploads());
    let upload_options = upload.is_none() && old.upload != new.upload;
    changes.extend(upload);
    if old.default_populate != new.default_populate
        || old.access != new.access
        // Compared as named, so labels written equal to the ones the slug makes are no change
        // either way, whichever form a schema was stored in.
        || old.labels_or_default() != new.labels_or_default()
        || old.folders != new.folders
        || old.lock_documents != new.lock_documents
        || old.import != new.import
        || old.export != new.export
        || upload_options
    {
        changes.push(Change::CollectionOptionsChanged);
    }
    if old.admin != new.admin {
        changes.push(Change::AdminChanged);
    }
    if old.url != new.url {
        changes.push(Change::UrlChanged);
    }
    if old.versions != new.versions {
        let max = |s: &CollectionSchema| s.versions.as_ref().map_or(0, |v| v.max_versions);
        changes.push(Change::VersionsChanged {
            drafts: (old.drafts(), new.drafts()),
            max_versions: (max(old), max(new)),
        });
    }
    Ok(SchemaDiff { changes, links })
}

/// What changes for the files an upload collection holds, if anything does.
fn upload_change(old: Option<&Upload>, new: Option<&Upload>) -> Option<Change> {
    let old = old?;
    let (sizes, focal_point, removed) = match new {
        None => (!old.image_sizes.is_empty(), old.focal_point, true),
        Some(new) => (
            old.image_sizes != new.image_sizes
                || old.with_metadata != new.with_metadata
                || pixel_limit(old) != pixel_limit(new),
            old.focal_point != new.focal_point,
            false,
        ),
    };
    (sizes || focal_point || removed).then_some(Change::UploadChanged {
        sizes,
        focal_point,
        removed,
    })
}

/// `constructorOptions.limitInputPixels`, the one constructor option a size is made with
/// (its decode cap); `failOn` only judges an upload.
fn pixel_limit(u: &Upload) -> Option<u64> {
    u.constructor_options
        .as_ref()
        .and_then(|c| c.limit_input_pixels)
}

fn compare(
    old: &[Field],
    new: &[Field],
    old_prefix: &str,
    new_prefix: &str,
    renames: &Renames,
    out: &mut Vec<Change>,
    links: &mut Vec<LinkChange>,
) -> Result<(), SchemaError> {
    let new_name = |f: &Field| {
        renames
            .get(&join(old_prefix, &f.name))
            .cloned()
            .unwrap_or_else(|| f.name.clone())
    };
    for o in old {
        let old_path = join(old_prefix, &o.name);
        let name = new_name(o);
        let new_path = join(new_prefix, &name);
        let renamed = name != o.name;
        if renamed
            && let Some(other) = old
                .iter()
                .find(|s| s.name != o.name && s.name != name && new_name(s) == name)
        {
            let mut both = [old_path.clone(), join(old_prefix, &other.name)];
            both.sort();
            return Err(invalid(format!(
                "can't rename both `{}` and `{}` to `{name}`",
                both[0], both[1]
            )));
        }
        // Another field is renamed onto this one's name, so this one is removed.
        let displaced = !renamed
            && old
                .iter()
                .any(|s| s.name != o.name && new_name(s) == o.name);
        let Some(n) = new.iter().find(|n| n.name == name && !displaced) else {
            if renamed {
                return Err(invalid(format!(
                    "can't rename `{old_path}` to `{name}`: there's no `{new_path}` in the new fields"
                )));
            }
            out.push(
                if o.virtual_path.is_some()
                    || o.computed
                    || matches!(o.kind, FieldKind::Join { .. })
                {
                    Change::VirtualRemoved { path: old_path }
                } else {
                    Change::Removed {
                        path: old_path,
                        kind: o.kind.name(),
                    }
                },
            );
            continue;
        };
        if renamed {
            out.push(Change::Renamed {
                from: old_path.clone(),
                to: new_path.clone(),
            });
        }
        // A join turned into a stored field: the join stored nothing, so nothing goes.
        if matches!(o.kind, FieldKind::Join { .. }) && !matches!(n.kind, FieldKind::Join { .. }) {
            out.push(Change::VirtualRemoved {
                path: old_path.clone(),
            });
            out.push(Change::Added {
                path: new_path,
                kind: n.kind.name(),
            });
            continue;
        }
        // A stored field turned virtual: what it stored goes.
        if o.virtual_path.is_none() && !o.computed && (n.virtual_path.is_some() || n.computed) {
            out.push(Change::TypeChanged {
                path: new_path,
                from: o.kind.name(),
                to: "virtual",
            });
            continue;
        }
        match (&o.kind, &n.kind) {
            (FieldKind::Group { fields: a }, FieldKind::Group { fields: b })
            | (FieldKind::Array { fields: a, .. }, FieldKind::Array { fields: b, .. }) => {
                if options(o) != options(n) {
                    out.push(Change::OptionsChanged {
                        path: new_path.clone(),
                    });
                }
                compare(a, b, &old_path, &new_path, renames, out, links)?;
            }
            // Block types are matched by slug, and their paths name it: `layout.hero.heading`.
            // A rich text field's block types are matched the same way, and its upload
            // nodes by collection (`body.@media.caption`).
            (FieldKind::Blocks { .. }, FieldKind::Blocks { .. })
            | (FieldKind::RichText { .. }, FieldKind::RichText { .. }) => {
                if options(o) != options(n) {
                    out.push(Change::OptionsChanged {
                        path: new_path.clone(),
                    });
                }
                let (a, b) = (o.kind.node_types(), n.kind.node_types());
                let what = |upload: bool| if upload { "upload" } else { "block" };
                for (upload, key, old_fields) in &a {
                    let old_type_path = join(&old_path, key);
                    let new_type_path = join(&new_path, key);
                    let Some((_, _, new_fields)) =
                        b.iter().find(|(u, k, _)| u == upload && k == key)
                    else {
                        // Rows of this type are kept as they are, so validation counts the
                        // documents still using it.
                        out.push(Change::Removed {
                            path: old_type_path,
                            kind: what(*upload),
                        });
                        continue;
                    };
                    let labels =
                        |kind: &FieldKind| kind.block(key).map(BlockDef::labels_or_default);
                    if labels(&o.kind) != labels(&n.kind) {
                        out.push(Change::OptionsChanged {
                            path: new_type_path.clone(),
                        });
                    }
                    compare(
                        old_fields,
                        new_fields,
                        &old_type_path,
                        &new_type_path,
                        renames,
                        out,
                        links,
                    )?;
                }
                for (upload, key, _) in b
                    .iter()
                    .filter(|(u, k, _)| !a.iter().any(|(ou, ok, _)| ou == u && ok == k))
                {
                    out.push(Change::Added {
                        path: join(&new_path, key),
                        kind: what(*upload),
                    });
                }
            }
            // Relationship and upload store links alike, so a change between them keeps them.
            (a, b)
                if a.link().zip(b.link()).is_some_and(|(x, y)| {
                    x.relation_to != y.relation_to || x.has_many != y.has_many
                }) =>
            {
                let (x, y) = (a.link().expect("a link"), b.link().expect("a link"));
                let (from, to, h1, h2) = (x.relation_to, y.relation_to, &x.has_many, &y.has_many);
                let keeps_every_target = from.targets().iter().all(|t| to.allows(t));
                let shrinks_to_one = *h1 && !*h2;
                // Several → more, with the same single/list shape: every stored link already fits.
                if from.is_polymorphic() && to.is_polymorphic() && h1 == h2 && keeps_every_target {
                    out.push(Change::OptionsChanged { path: new_path });
                } else {
                    let describe = |r: &RelationTo, many: bool| {
                        if many {
                            format!("a list of links to {r}")
                        } else {
                            r.to_string()
                        }
                    };
                    let (from_text, to_text) = (describe(from, *h1), describe(to, *h2));
                    out.push(if keeps_every_target && !shrinks_to_one {
                        Change::Relinked {
                            path: new_path.clone(),
                            from: from_text,
                            to: to_text,
                        }
                    } else {
                        Change::Retargeted {
                            path: new_path.clone(),
                            from: from_text,
                            to: to_text,
                        }
                    });
                    links.push(LinkChange {
                        path: new_path.clone(),
                        from: from.clone(),
                        to: to.clone(),
                        from_many: *h1,
                        to_many: *h2,
                    });
                    // Other option changes on the same field are still worth showing.
                    if options_ignoring_targets(o) != options_ignoring_targets(n) {
                        out.push(Change::OptionsChanged { path: new_path });
                    }
                }
            }
            _ if !same_type(&o.kind, &n.kind) => out.push(Change::TypeChanged {
                path: new_path,
                from: o.kind.name(),
                to: n.kind.name(),
            }),
            _ => {
                if options(o) != options(n) {
                    out.push(Change::OptionsChanged { path: new_path });
                }
            }
        }
    }
    for n in new {
        if !old.iter().any(|o| new_name(o) == n.name) {
            out.push(Change::Added {
                path: join(new_prefix, &n.name),
                kind: n.kind.name(),
            });
        }
    }
    Ok(())
}

/// A field with its name and nested fields blanked, so two can be compared on options alone.
fn options(f: &Field) -> Field {
    let mut f = f.clone();
    f.name.clear();
    match &mut f.kind {
        FieldKind::Group { fields } | FieldKind::Array { fields, .. } => fields.clear(),
        FieldKind::Blocks { blocks, .. } => blocks.clear(),
        // Its block types and upload nodes are compared one by one.
        FieldKind::RichText { blocks, upload, .. } => {
            blocks.clear();
            *upload = None;
        }
        _ => {}
    }
    f
}

/// The field at a rename path, where a path into blocks names the block type
/// (`layout.hero.heading`), and one into rich text's upload nodes their collection
/// (`body.@media.caption`). A block type itself isn't a field, so it can't be renamed.
fn field_at<'a>(fields: &'a [Field], path: &str) -> Option<&'a Field> {
    let mut segments = path.split('.');
    let mut current = fields;
    let mut found = None;
    while let Some(segment) = segments.next() {
        let f = current.iter().find(|f| f.name == segment)?;
        found = Some(f);
        current = match &f.kind {
            FieldKind::Group { fields } | FieldKind::Array { fields, .. } => fields,
            FieldKind::Blocks { .. } | FieldKind::RichText { .. } => match segments.next() {
                Some(key) => {
                    found = None;
                    f.kind.node_type_at(key)?.1
                }
                None => &[],
            },
            _ => &[],
        };
    }
    found
}

/// Calls `f` on the fields of each block or upload node (`upload`) of type `key`
/// (`node_types`) in rich text `text`.
fn for_nodes_of(
    text: &mut Value,
    upload: bool,
    key: &str,
    f: &mut impl FnMut(&mut Map<String, Value>),
) {
    crate::richtext::field_nodes_mut(text, &mut |u, k, attrs| {
        if u == upload
            && k == key
            && let Some(Value::Object(fields)) = attrs.get_mut("fields")
        {
            f(fields);
        }
    });
}

/// The rows of a `blocks` value whose type is `slug`.
fn rows_of<'a>(
    rows: &'a mut [Value],
    slug: &'a str,
) -> impl Iterator<Item = &'a mut Map<String, Value>> {
    rows.iter_mut()
        .filter_map(Value::as_object_mut)
        .filter(move |row| row.get("blockType").and_then(Value::as_str) == Some(slug))
}

/// `options`, but also blind to a relationship's targets and list setting, which `compare`
/// reports separately.
fn options_ignoring_targets(f: &Field) -> Field {
    let mut f = options(f);
    if let FieldKind::Relationship {
        relation_to,
        has_many,
        ..
    }
    | FieldKind::Upload {
        relation_to,
        has_many,
        ..
    } = &mut f.kind
    {
        *relation_to = RelationTo::One(String::new());
        *has_many = false;
    }
    f
}

pub(crate) fn same_type(a: &FieldKind, b: &FieldKind) -> bool {
    use FieldKind::{Code, Number, Radio, Select, Text, Textarea};
    match (a, b) {
        // Turning `hasMany` on or off changes the stored shape.
        (Text { has_many: x, .. }, Text { has_many: y, .. }) => x == y,
        (Number { has_many: x, .. }, Number { has_many: y, .. }) => x == y,
        // Same stored shape, so a change between them is an option change.
        (
            Text {
                has_many: false, ..
            }
            | Textarea { .. }
            | Code { .. },
            Text {
                has_many: false, ..
            }
            | Textarea { .. }
            | Code { .. },
        ) => true,
        (
            Radio { .. }
            | Select {
                multiple: false, ..
            },
            Radio { .. }
            | Select {
                multiple: false, ..
            },
        ) => true,
        (FieldKind::Select { multiple: x, .. }, FieldKind::Select { multiple: y, .. }) => x == y,
        (FieldKind::Date { date_only: x }, FieldKind::Date { date_only: y }) => x == y,
        // The same stored links; `hasMany` changes the shape.
        _ if a.link().is_some() && b.link().is_some() => {
            a.link().map(|l| l.has_many) == b.link().map(|l| l.has_many)
        }
        _ => a.name() == b.name(),
    }
}

fn join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

/// Reshapes a stored document for a new schema: applies renames, drops values the new
/// schema has no field for, and fills in new fields' defaults at every depth. Values whose type changed
/// are left alone; validation reports them.
pub fn migrate_document(
    new: &[Field],
    renames: &Renames,
    doc: &Map<String, Value>,
) -> Map<String, Value> {
    let new: &[Field] = &data_fields(new);
    let mut doc = doc.clone();
    // Renames are grouped by the object they happen in and applied deepest first, so a
    // renamed group's children are still found under its old name. Within one object every
    // source is taken out before any target goes in, so swaps and chains keep their data.
    let mut by_parent: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for (from, to) in renames {
        let (parent, name) = from.rsplit_once('.').unwrap_or(("", from.as_str()));
        by_parent
            .entry(parent)
            .or_default()
            .push((name, to.as_str()));
    }
    let mut parents: Vec<(&str, Vec<(&str, &str)>)> = by_parent.into_iter().collect();
    parents.sort_by_key(|(parent, _)| std::cmp::Reverse(depth(parent)));
    for (parent, batch) in parents {
        let segments: Vec<&str> = if parent.is_empty() {
            Vec::new()
        } else {
            parent.split('.').collect()
        };
        rename_batch(&mut doc, new, &segments, "", renames, &batch);
    }
    prune(new, &mut doc);
    crate::validate::apply_defaults(new, &mut doc);
    doc
}

/// Whether `doc` holds anything at `path`, a path a change names in `fields`: through
/// groups, any array row, and block rows or rich text nodes of the type the path names
/// (`layout.hero.heading`, `body.@media.caption`). `null`, `""`, `[]`, a group holding
/// nothing and empty rich text hold nothing. A path ending at a block or node type holds
/// when a row or node of that type exists.
pub fn holds_value(fields: &[Field], doc: &Map<String, Value>, path: &str) -> bool {
    let segments: Vec<&str> = path.split('.').collect();
    holds_at(&data_fields(fields), doc, &segments)
}

fn holds_at(fields: &[Field], obj: &Map<String, Value>, segments: &[&str]) -> bool {
    let [head, rest @ ..] = segments else {
        return false;
    };
    let Some(value) = obj.get(*head) else {
        return false;
    };
    let kind = fields.iter().find(|f| f.name == *head).map(|f| &f.kind);
    if rest.is_empty() {
        return has_value(kind, value);
    }
    let Some(kind) = kind else {
        return false;
    };
    match (kind, value) {
        (FieldKind::Group { fields }, Value::Object(inner)) => holds_at(fields, inner, rest),
        (FieldKind::Array { fields, .. }, Value::Array(rows)) => rows
            .iter()
            .filter_map(Value::as_object)
            .any(|row| holds_at(fields, row, rest)),
        (kind @ FieldKind::Blocks { .. }, Value::Array(rows)) => {
            let [slug, rest @ ..] = rest else {
                return false;
            };
            let mut rows = rows
                .iter()
                .filter_map(Value::as_object)
                .filter(|row| row.get("blockType").and_then(Value::as_str) == Some(*slug));
            match kind.block(slug) {
                _ if rest.is_empty() => rows.next().is_some(),
                Some(block) => rows.any(|row| holds_at(&block.fields, row, rest)),
                None => false,
            }
        }
        (kind @ FieldKind::RichText { .. }, text) => {
            let [key, rest @ ..] = rest else {
                return false;
            };
            let mut nodes = crate::richtext::field_nodes(text)
                .into_iter()
                .filter(|(_, k, _)| k == key);
            match kind.node_type_at(key) {
                _ if rest.is_empty() => nodes.next().is_some(),
                Some((_, fields)) => nodes.any(|(_, _, attrs)| {
                    attrs
                        .get("fields")
                        .and_then(Value::as_object)
                        .is_some_and(|inner| holds_at(fields, inner, rest))
                }),
                None => false,
            }
        }
        _ => false,
    }
}

/// Whether `value`, stored for a field of `kind`, holds anything an editor put there.
fn has_value(kind: Option<&FieldKind>, value: &Value) -> bool {
    match (kind, value) {
        (_, Value::Null) => false,
        (_, Value::String(s)) => !s.is_empty(),
        (_, Value::Array(items)) => !items.is_empty(),
        (Some(FieldKind::Group { fields }), Value::Object(inner)) => fields.iter().any(|f| {
            inner
                .get(&f.name)
                .is_some_and(|v| has_value(Some(&f.kind), v))
        }),
        (Some(FieldKind::RichText { .. }), text) => !crate::richtext::is_empty(text),
        _ => true,
    }
}

/// Whether validation's `error_path` in `doc` (`items.2.label`, `layout.0.heading`,
/// `body.content.1.attrs.fields.by`) is at `path`, a path a change names in `fields`, or
/// under it: array indexes dropped, block rows and rich text nodes named by their type.
pub fn error_under(
    fields: &[Field],
    doc: &Map<String, Value>,
    error_path: &str,
    path: &str,
) -> bool {
    is_under(&error_change_path(fields, doc, error_path), path)
}

/// Validation's `error_path` in `doc` as a change in `fields` would name it: `items.label`
/// for `items.2.label`, `layout.hero.heading` for `layout.0.heading` on a hero row. Map
/// each error once, then test it against every change with `is_under`.
pub fn error_change_path(fields: &[Field], doc: &Map<String, Value>, error_path: &str) -> String {
    let segments: Vec<&str> = error_path.split('.').collect();
    let mut named = Vec::new();
    change_path(&data_fields(fields), doc, &segments, &mut named);
    named.join(".")
}

/// Whether `named` is `path` or a path under it.
pub fn is_under(named: &str, path: &str) -> bool {
    named
        .strip_prefix(path)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// Row `i` of `rows`, when `i` is an index and the row an object.
fn row<'v>(rows: &'v [Value], i: &str) -> Option<&'v Map<String, Value>> {
    rows.get(i.parse::<usize>().ok()?)?.as_object()
}

/// Pushes the `segments` of an error path onto `out` as a change names them. What `obj`
/// doesn't lead through is pushed as it is.
fn change_path(
    fields: &[Field],
    obj: &Map<String, Value>,
    segments: &[&str],
    out: &mut Vec<String>,
) {
    let [head, rest @ ..] = segments else {
        return;
    };
    out.push((*head).to_owned());
    let kind = fields.iter().find(|f| f.name == *head).map(|f| &f.kind);
    match (kind, obj.get(*head), rest) {
        (Some(FieldKind::Group { fields }), Some(Value::Object(inner)), _) => {
            return change_path(fields, inner, rest, out);
        }
        (Some(FieldKind::Array { fields, .. }), Some(Value::Array(rows)), [i, rest @ ..]) => {
            if let Some(inner) = row(rows, i) {
                return change_path(fields, inner, rest, out);
            }
        }
        (Some(kind @ FieldKind::Blocks { .. }), Some(Value::Array(rows)), [i, rest @ ..]) => {
            let typed = row(rows, i).and_then(|inner| {
                let slug = inner.get("blockType")?.as_str()?;
                Some((slug, inner, kind.block(slug)?))
            });
            if let Some((slug, inner, block)) = typed {
                out.push(slug.to_owned());
                return change_path(&block.fields, inner, rest, out);
            }
        }
        (Some(kind @ FieldKind::RichText { .. }), Some(text), _) => {
            use crate::richtext::Item;
            let within = rest.join(".");
            for (at, item) in crate::richtext::items(text) {
                let (upload, attrs) = match item {
                    Item::Block(attrs) => (false, attrs),
                    Item::Upload(Value::Object(attrs)) => (true, attrs),
                    _ => continue,
                };
                let Some(under) = within.strip_prefix(&format!("{at}.fields.")) else {
                    continue;
                };
                let key = crate::richtext::node_key(upload, attrs);
                let (Some(fields), Some(Value::Object(inner))) =
                    (kind.node_type(upload, &key), attrs.get("fields"))
                else {
                    break;
                };
                out.push(key);
                let under: Vec<&str> = under.split('.').collect();
                return change_path(fields, inner, &under, out);
            }
        }
        _ => {}
    }
    out.extend(rest.iter().map(|s| (*s).to_owned()));
}

/// `path`, a field path in the new schema, as the stored documents still name it before
/// `renames` are applied: `meta.headline` is `seo.title` after `seo → meta` and
/// `seo.title → headline`.
pub fn old_path(renames: &Renames, path: &str) -> String {
    let mut old = String::new();
    for segment in path.split('.') {
        let from = renames.iter().find_map(|(from, to)| {
            let (parent, name) = from.rsplit_once('.').unwrap_or(("", from.as_str()));
            (parent == old && to == segment).then_some(name)
        });
        old = join(&old, from.unwrap_or(segment));
    }
    old
}

/// A `where` written for the new schema, with its field paths as stored documents still
/// name them before `renames` (`old_path`), so it can run on them.
pub fn filter_before_renames(renames: &Renames, filter: &Map<String, Value>) -> Map<String, Value> {
    let group = |v: &Value| match v {
        Value::Object(m) => Value::Object(filter_before_renames(renames, m)),
        other => other.clone(),
    };
    filter
        .iter()
        .map(|(key, value)| match (key.as_str(), value) {
            ("and" | "or", Value::Array(items)) => {
                (key.clone(), Value::Array(items.iter().map(group).collect()))
            }
            ("and" | "or", Value::Object(m)) => (
                key.clone(),
                Value::Object(m.iter().map(|(k, v)| (k.clone(), group(v))).collect()),
            ),
            _ => (old_path(renames, key), value.clone()),
        })
        .collect()
}

fn depth(path: &str) -> usize {
    if path.is_empty() {
        0
    } else {
        path.matches('.').count() + 1
    }
}

/// Applies one batch of renames in the object at `segments` (old names). `fields` are the
/// new fields at this level, found through `renames`, so a path into blocks reaches only
/// rows of the block type it names.
fn rename_batch(
    obj: &mut Map<String, Value>,
    fields: &[Field],
    segments: &[&str],
    prefix: &str,
    renames: &Renames,
    batch: &[(&str, &str)],
) {
    match segments {
        [] => {
            let taken: Vec<(&str, Value)> = batch
                .iter()
                .filter_map(|(from, to)| obj.remove(*from).map(|value| (*to, value)))
                .collect();
            // A target's old value belonged to a field this change removes.
            for (_, to) in batch {
                obj.remove(*to);
            }
            for (to, value) in taken {
                obj.insert(to.to_owned(), value);
            }
        }
        [head, rest @ ..] => {
            let old_path = join(prefix, head);
            let name = renames.get(&old_path).map_or(*head, String::as_str);
            let Some(f) = fields.iter().find(|f| f.name == name) else {
                // Gone from the new schema, so pruned anyway.
                return;
            };
            match (&f.kind, obj.get_mut(*head)) {
                (FieldKind::Group { fields }, Some(Value::Object(inner))) => {
                    rename_batch(inner, fields, rest, &old_path, renames, batch)
                }
                (FieldKind::Array { fields, .. }, Some(Value::Array(rows))) => {
                    for inner in rows.iter_mut().filter_map(Value::as_object_mut) {
                        rename_batch(inner, fields, rest, &old_path, renames, batch);
                    }
                }
                (kind @ FieldKind::Blocks { .. }, Some(Value::Array(rows))) => {
                    let [slug, rest @ ..] = rest else { return };
                    let Some(block) = kind.block(slug) else {
                        return;
                    };
                    let block_path = join(&old_path, slug);
                    for inner in rows_of(rows, slug) {
                        rename_batch(inner, &block.fields, rest, &block_path, renames, batch);
                    }
                }
                (kind @ FieldKind::RichText { .. }, Some(text)) => {
                    let [key, rest @ ..] = rest else { return };
                    let Some((upload, fields)) = kind.node_type_at(key) else {
                        return;
                    };
                    let type_path = join(&old_path, key);
                    for_nodes_of(text, upload, key, &mut |inner| {
                        rename_batch(inner, fields, rest, &type_path, renames, batch)
                    });
                }
                _ => {}
            }
        }
    }
}

/// Converts stored links for relationships whose targets changed: wraps plain IDs as
/// `{relationTo, value}` when a field gains targets, unwraps links to the one remaining
/// target, and drops links whose collection is no longer allowed. Paths are in the new
/// schema (`fields`, as data), so call this after `migrate_document`. Returns whether any
/// link was dropped.
pub fn relink(fields: &[Field], doc: &mut Map<String, Value>, links: &[LinkChange]) -> bool {
    let mut dropped = false;
    for change in links {
        let segments: Vec<&str> = change.path.split('.').collect();
        dropped |= relink_at(fields, doc, &segments, change);
    }
    dropped
}

fn relink_at(
    fields: &[Field],
    obj: &mut Map<String, Value>,
    segments: &[&str],
    change: &LinkChange,
) -> bool {
    match segments {
        [name] => {
            let Some(value) = obj.get(*name) else {
                return false;
            };
            if value.is_null() {
                return false;
            }
            let links: Vec<Value> = match (change.from_many, value) {
                (true, Value::Array(items)) => items.clone(),
                // A list field whose value isn't a list: leave it for validation.
                (true, _) => return false,
                (false, single) => vec![single.clone()],
            };
            let before = links.len();
            let mut kept: Vec<Value> = links
                .iter()
                .filter_map(|v| convert_link(v, change))
                .collect();
            let mut dropped = kept.len() < before;
            if change.to_many {
                obj.insert((*name).to_owned(), Value::Array(kept));
            } else {
                dropped |= kept.len() > 1;
                kept.truncate(1);
                match kept.pop() {
                    Some(first) => {
                        obj.insert((*name).to_owned(), first);
                    }
                    None => {
                        obj.remove(*name);
                    }
                }
            }
            dropped
        }
        [head, rest @ ..] => {
            let kind = fields.iter().find(|f| f.name == *head).map(|f| &f.kind);
            match (kind, obj.get_mut(*head)) {
                (Some(FieldKind::Group { fields }), Some(Value::Object(inner))) => {
                    relink_at(fields, inner, rest, change)
                }
                (Some(FieldKind::Array { fields, .. }), Some(Value::Array(rows))) => rows
                    .iter_mut()
                    .filter_map(Value::as_object_mut)
                    .fold(false, |any, inner| {
                        relink_at(fields, inner, rest, change) | any
                    }),
                (Some(kind @ FieldKind::Blocks { .. }), Some(Value::Array(rows))) => {
                    let [slug, rest @ ..] = rest else {
                        return false;
                    };
                    let Some(block) = kind.block(slug) else {
                        return false;
                    };
                    rows_of(rows, slug).fold(false, |any, inner| {
                        relink_at(&block.fields, inner, rest, change) | any
                    })
                }
                (Some(kind @ FieldKind::RichText { .. }), Some(text)) => {
                    let [key, rest @ ..] = rest else {
                        return false;
                    };
                    let Some((upload, fields)) = kind.node_type_at(key) else {
                        return false;
                    };
                    let mut dropped = false;
                    for_nodes_of(text, upload, key, &mut |inner| {
                        dropped |= relink_at(fields, inner, rest, change)
                    });
                    dropped
                }
                _ => false,
            }
        }
        [] => false,
    }
}

/// One link in its new shape, or `None` when it's a real link whose collection is no longer
/// allowed. Values in any other shape are left alone for validation to report.
fn convert_link(v: &Value, change: &LinkChange) -> Option<Value> {
    let linked_collection = |o: &Map<String, Value>| {
        o.get("relationTo")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    match (&change.from, &change.to, v) {
        (RelationTo::One(old), RelationTo::Many(allowed), Value::String(id)) => allowed
            .contains(old)
            .then(|| serde_json::json!({ "relationTo": old, "value": id })),
        (RelationTo::One(old), RelationTo::One(new), Value::String(_)) => {
            (old == new).then(|| v.clone())
        }
        (RelationTo::Many(_), RelationTo::One(only), Value::Object(o)) => {
            match linked_collection(o) {
                Some(t) if t == *only => Some(o.get("value").cloned().unwrap_or_else(|| v.clone())),
                Some(_) => None,
                None => Some(v.clone()),
            }
        }
        (RelationTo::Many(_), RelationTo::Many(allowed), Value::Object(o)) => {
            match linked_collection(o) {
                Some(t) if !allowed.contains(&t) => None,
                _ => Some(v.clone()),
            }
        }
        _ => Some(v.clone()),
    }
}

fn prune(fields: &[Field], obj: &mut Map<String, Value>) {
    // Virtual values are read on the way out, never stored.
    obj.retain(|key, _| {
        fields.iter().any(|f| {
            &f.name == key
                && f.virtual_path.is_none()
                && !f.computed
                && !matches!(f.kind, FieldKind::Join { .. })
        })
    });
    for f in fields {
        match (&f.kind, obj.get_mut(&f.name)) {
            (FieldKind::Group { fields }, Some(Value::Object(inner))) => prune(fields, inner),
            (FieldKind::Array { fields, .. }, Some(Value::Array(rows))) => {
                for row in rows {
                    if let Value::Object(inner) = row {
                        prune(fields, inner);
                    }
                }
            }
            // A row whose block type is gone is left whole for validation to report.
            (kind @ FieldKind::Blocks { .. }, Some(Value::Array(rows))) => {
                for inner in rows.iter_mut().filter_map(Value::as_object_mut) {
                    let Some(block) = inner
                        .get("blockType")
                        .and_then(Value::as_str)
                        .and_then(|slug| kind.block(slug))
                    else {
                        continue;
                    };
                    let keys: Vec<(String, Value)> = BLOCK_ROW_KEYS
                        .iter()
                        .filter_map(|k| inner.remove(*k).map(|v| ((*k).to_owned(), v)))
                        .collect();
                    prune(&block.fields, inner);
                    inner.extend(keys);
                }
            }
            // So is a block or upload node; its fields are pruned like a row's.
            (kind @ FieldKind::RichText { .. }, Some(text)) => {
                crate::richtext::field_nodes_mut(text, &mut |upload, key, attrs| {
                    let Some(fields) = kind.node_type(upload, key) else {
                        return;
                    };
                    if let Some(Value::Object(inner)) = attrs.get_mut("fields") {
                        prune(fields, inner);
                    }
                })
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema(v: Value) -> CollectionSchema {
        serde_json::from_value(v).unwrap()
    }

    fn renames(pairs: &[(&str, &str)]) -> Renames {
        pairs
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    }

    #[test]
    fn a_lock_change_is_an_options_change() {
        let on = schema(json!({"slug": "posts", "fields": []}));
        let off = schema(json!({"slug": "posts", "fields": [], "lockDocuments": false}));
        let d = diff(&on, &off, &Renames::new()).unwrap();
        assert_eq!(d.changes, vec![Change::CollectionOptionsChanged]);
        for option in ["import", "export"] {
            let off = schema(json!({"slug": "posts", "fields": [], option: false}));
            let d = diff(&on, &off, &Renames::new()).unwrap();
            assert_eq!(
                d.changes,
                vec![Change::CollectionOptionsChanged],
                "{option}"
            );
        }
    }

    #[test]
    fn reports_every_kind_of_change() {
        let old = schema(json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"name": "summary", "type": "textarea"},
            {"name": "price", "type": "number"},
            {"name": "seo", "type": "group", "fields": [{"name": "title", "type": "text"}]}
        ]}));
        let new = schema(json!({"slug": "posts", "fields": [
            {"name": "headline", "type": "text", "required": true},
            {"name": "price", "type": "text"},
            {"name": "seo", "type": "group", "fields": [
                {"name": "title", "type": "text"},
                {"name": "description", "type": "textarea"}
            ]}
        ]}));
        let d = diff(&old, &new, &renames(&[("title", "headline")])).unwrap();
        assert_eq!(
            d.changes,
            vec![
                Change::Renamed {
                    from: "title".into(),
                    to: "headline".into()
                },
                Change::OptionsChanged {
                    path: "headline".into()
                },
                Change::Removed {
                    path: "summary".into(),
                    kind: "textarea"
                },
                Change::TypeChanged {
                    path: "price".into(),
                    from: "number",
                    to: "text"
                },
                Change::Added {
                    path: "seo.description".into(),
                    kind: "textarea"
                },
            ]
        );
        assert!(d.is_destructive());
        assert_eq!(
            serde_json::to_value(&d.changes[0]).unwrap(),
            json!({"type": "renamed", "from": "title", "to": "headline"})
        );
    }

    #[test]
    fn a_filter_reads_through_renames_to_the_stored_names() {
        let r = renames(&[("seo", "meta"), ("seo.title", "headline"), ("body", "text")]);
        assert_eq!(old_path(&r, "meta.headline"), "seo.title");
        assert_eq!(old_path(&r, "meta.other"), "seo.other");
        assert_eq!(old_path(&r, "author.name"), "author.name");
        let filter = json!({"text": {"exists": true}, "or": [{"meta.headline": {"equals": "x"}}],
                            "and": {"0": {"untouched": {"equals": 1}}}});
        assert_eq!(
            Value::Object(filter_before_renames(&r, filter.as_object().unwrap())),
            json!({"body": {"exists": true}, "or": [{"seo.title": {"equals": "x"}}],
                   "and": {"0": {"untouched": {"equals": 1}}}})
        );
    }

    #[test]
    fn renames_a_group_and_its_children_together() {
        let old = schema(json!({"slug": "posts", "fields": [
            {"name": "seo", "type": "group", "fields": [{"name": "title", "type": "text"}]}
        ]}));
        let new = schema(json!({"slug": "posts", "fields": [
            {"name": "meta", "type": "group", "fields": [{"name": "headline", "type": "text"}]}
        ]}));
        let d = diff(
            &old,
            &new,
            &renames(&[("seo", "meta"), ("seo.title", "headline")]),
        )
        .unwrap();
        assert_eq!(
            d.changes,
            vec![
                Change::Renamed {
                    from: "seo".into(),
                    to: "meta".into()
                },
                Change::Renamed {
                    from: "seo.title".into(),
                    to: "meta.headline".into()
                },
            ]
        );
        assert!(!d.is_destructive());
    }

    #[test]
    fn unchanged_schemas_have_no_changes() {
        let s = schema(json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]}));
        assert!(diff(&s, &s, &Renames::new()).unwrap().is_empty());
    }

    #[test]
    fn refuses_changes_it_cant_carry_out() {
        let old = schema(json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"}, {"name": "name", "type": "text"}
        ]}));
        let cases = [
            (
                json!({"slug": "articles", "fields": []}),
                vec![],
                "renaming a collection isn't supported yet",
            ),
            (
                json!({"slug": "posts", "kind": "global", "fields": []}),
                vec![],
                "a collection can't become a global",
            ),
            (
                json!({"slug": "posts", "fields": []}),
                vec![("nope", "x")],
                "can't rename `nope`: there's no such field",
            ),
            (
                json!({"slug": "posts", "fields": [{"name": "name", "type": "text"}]}),
                vec![("title", "heading")],
                "can't rename `title` to `heading`: there's no `heading` in the new fields",
            ),
            (
                json!({"slug": "posts", "fields": [{"name": "label", "type": "text"}]}),
                vec![("title", "label"), ("name", "label")],
                "can't rename both `name` and `title` to `label`",
            ),
        ];
        for (new, pairs, message) in cases {
            let err = diff(&old, &schema(new), &renames(&pairs)).unwrap_err();
            assert_eq!(err.to_string(), message);
        }
    }
    #[test]
    fn changing_default_populate_is_a_change() {
        let old = schema(json!({"slug": "authors", "fields": [{"name": "name", "type": "text"}]}));
        let new = schema(json!({"slug": "authors", "defaultPopulate": {"name": true},
                                "fields": [{"name": "name", "type": "text"}]}));
        let d = diff(&old, &new, &Renames::new()).unwrap();
        assert_eq!(d.changes, vec![Change::CollectionOptionsChanged]);
        assert!(!d.is_destructive());
    }

    #[test]
    fn versions_change_is_reported() {
        let with = |versions: Value| {
            schema(json!({"slug": "posts", "versions": versions,
                          "fields": [{"name": "title", "type": "text"}]}))
        };
        let changes = |old: Value, new: Value| {
            diff(&with(old), &with(new), &Renames::new())
                .unwrap()
                .changes
        };
        assert_eq!(
            changes(json!(null), json!({"drafts": true})),
            vec![Change::VersionsChanged {
                drafts: (false, true),
                max_versions: (0, 100)
            }]
        );
        assert_eq!(
            changes(json!({"drafts": true}), json!({"maxVersions": 5})),
            vec![Change::VersionsChanged {
                drafts: (true, false),
                max_versions: (100, 5)
            }]
        );
        assert_eq!(
            changes(
                json!({"drafts": true}),
                json!({"drafts": {"autosave": {"interval": 500}}})
            ),
            vec![Change::VersionsChanged {
                drafts: (true, true),
                max_versions: (100, 100)
            }]
        );
        assert_eq!(changes(json!({}), json!({"maxVersions": 100})), vec![]);
        let d = diff(&with(json!(null)), &with(json!({})), &Renames::new()).unwrap();
        assert!(
            !d.is_destructive(),
            "Task 2 decides when pruning needs confirm"
        );
        assert_eq!(
            serde_json::to_value(&d.changes).unwrap(),
            json!([{"type": "versionsChanged", "drafts": [false, false], "maxVersions": [0, 100]}])
        );
    }

    #[test]
    fn schema_changes_fill_nested_defaults() {
        let new = schema(json!({"slug": "posts", "fields": [
            {"name": "seo", "type": "group", "fields": [
                {"name": "title", "type": "text"},
                {"name": "index", "type": "boolean", "default": true}
            ]}
        ]}));
        let doc = json!({"seo": {"title": "T"}});
        assert_eq!(
            Value::Object(migrate_document(
                &new.fields,
                &Renames::new(),
                doc.as_object().unwrap()
            )),
            json!({"seo": {"title": "T", "index": true}})
        );
    }

    #[test]
    fn renaming_onto_a_removed_fields_name() {
        let old = schema(json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"}, {"name": "name", "type": "text"}
        ]}));
        let new = schema(json!({"slug": "posts", "fields": [{"name": "name", "type": "text"}]}));
        let r = renames(&[("title", "name")]);
        let d = diff(&old, &new, &r).unwrap();
        assert_eq!(
            d.changes,
            vec![
                Change::Renamed {
                    from: "title".into(),
                    to: "name".into()
                },
                Change::Removed {
                    path: "name".into(),
                    kind: "text"
                },
            ]
        );
        assert!(d.is_destructive());
        let doc = json!({"title": "T", "name": "N"});
        assert_eq!(
            Value::Object(migrate_document(&new.fields, &r, doc.as_object().unwrap())),
            json!({"name": "T"})
        );
        let doc = json!({"name": "N"});
        assert_eq!(
            Value::Object(migrate_document(&new.fields, &r, doc.as_object().unwrap())),
            json!({}),
            "the removed field's value goes even when there's nothing to move in"
        );
    }

    #[test]
    fn migrate_document_renames_prunes_and_fills_defaults() {
        let new = schema(json!({"slug": "posts", "fields": [
            {"name": "headline", "type": "text"},
            {"name": "meta", "type": "group", "fields": [{"name": "headline", "type": "text"}]},
            {"name": "links", "type": "array", "fields": [{"name": "href", "type": "url"}]},
            {"name": "featured", "type": "boolean", "default": false}
        ]}));
        let doc = json!({
            "title": "T",
            "seo": {"title": "S", "junk": 1},
            "links": [{"url": "https://a.example", "old": 1}, {"url": "https://b.example"}],
            "summary": "gone"
        });
        let r = renames(&[
            ("title", "headline"),
            ("seo", "meta"),
            ("seo.title", "headline"),
            ("links.url", "href"),
        ]);
        let out = migrate_document(&new.fields, &r, doc.as_object().unwrap());
        assert_eq!(
            Value::Object(out),
            json!({
                "headline": "T",
                "meta": {"headline": "S"},
                "links": [{"href": "https://a.example"}, {"href": "https://b.example"}],
                "featured": false
            })
        );
    }

    #[test]
    fn swapped_and_chained_renames_keep_every_value() {
        let new = schema(json!({"slug": "posts", "fields": [
            {"name": "a", "type": "text"}, {"name": "b", "type": "text"}, {"name": "c", "type": "text"}
        ]}));
        let doc = json!({"a": "A", "b": "B"});
        let swap = migrate_document(
            &new.fields,
            &renames(&[("a", "b"), ("b", "a")]),
            doc.as_object().unwrap(),
        );
        assert_eq!(Value::Object(swap), json!({"a": "B", "b": "A"}));
        let chain = migrate_document(
            &new.fields,
            &renames(&[("a", "b"), ("b", "c")]),
            doc.as_object().unwrap(),
        );
        assert_eq!(Value::Object(chain), json!({"b": "A", "c": "B"}));

        let rows = schema(
            json!({"slug": "p", "fields": [{"name": "rows", "type": "array", "fields": [
                {"name": "x", "type": "text"}, {"name": "y", "type": "text"}
            ]}]}),
        );
        let doc = json!({"rows": [{"x": "1", "y": "2"}]});
        let out = migrate_document(
            &rows.fields,
            &renames(&[("rows.x", "y"), ("rows.y", "x")]),
            doc.as_object().unwrap(),
        );
        assert_eq!(Value::Object(out), json!({"rows": [{"x": "2", "y": "1"}]}));

        let old = schema(
            json!({"slug": "posts", "fields": [{"name": "a", "type": "text"}, {"name": "b", "type": "text"}]}),
        );
        assert_eq!(
            diff(&old, &old, &renames(&[("a", "b"), ("b", "a")]))
                .unwrap()
                .changes
                .len(),
            2
        );
    }

    #[test]
    fn same_shaped_types_change_options_not_type() {
        let old = schema(json!({"slug": "posts", "fields": [
            {"name": "body", "type": "text"},
            {"name": "size", "type": "select", "options": ["s", "l"]}
        ]}));
        let new = schema(json!({"slug": "posts", "fields": [
            {"name": "body", "type": "code"},
            {"name": "size", "type": "radio", "options": ["s", "l"]}
        ]}));
        let d = diff(&old, &new, &Renames::new()).unwrap();
        assert_eq!(
            d.changes,
            vec![
                Change::OptionsChanged {
                    path: "body".into()
                },
                Change::OptionsChanged {
                    path: "size".into()
                },
            ]
        );
        assert!(!d.is_destructive());
    }
    #[test]
    fn toggling_has_many_is_a_type_change() {
        let old = schema(json!({"slug": "posts", "fields": [{"name": "tags", "type": "text"}]}));
        let new = schema(
            json!({"slug": "posts", "fields": [{"name": "tags", "type": "text", "hasMany": true}]}),
        );
        let d = diff(&old, &new, &Renames::new()).unwrap();
        assert!(d.is_destructive(), "{:?}", d.changes);
    }
    #[test]
    fn changing_only_admin_is_its_own_change() {
        let old = schema(json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]}));
        let new = schema(
            json!({"slug": "posts", "admin": {"preview": {"url": "/{title}"}},
                                "fields": [{"name": "title", "type": "text"}]}),
        );
        let d = diff(&old, &new, &Renames::new()).unwrap();
        assert_eq!(d.changes, vec![Change::AdminChanged]);
        assert!(!d.is_destructive());
    }

    #[test]
    fn changing_only_url_is_its_own_change() {
        let title = json!({"name": "title", "type": "text"});
        let old = schema(json!({"slug": "posts", "fields": [title]}));
        let new = schema(json!({"slug": "posts", "url": "/{title}", "fields": [title]}));
        let d = diff(&old, &new, &Renames::new()).unwrap();
        assert_eq!(d.changes, vec![Change::UrlChanged]);
        assert!(!d.is_destructive());
        // Moved into a row as well, it's both.
        let moved = schema(json!({"slug": "posts", "url": "/{title}",
            "fields": [{"type": "row", "fields": [title]}]}));
        let d = diff(&old, &moved, &Renames::new()).unwrap();
        assert_eq!(d.changes, vec![Change::LayoutChanged, Change::UrlChanged]);
    }

    #[test]
    fn moving_fields_between_layout_containers_is_a_layout_change() {
        let old = schema(
            json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}, {"name": "body", "type": "textarea"}]}),
        );
        let new = schema(json!({"slug": "posts", "fields": [
            {"type": "row", "fields": [{"name": "title", "type": "text"}]},
            {"type": "collapsible", "label": "Body", "fields": [{"name": "body", "type": "textarea"}]}
        ]}));
        let d = diff(&old, &new, &Renames::new()).unwrap();
        assert_eq!(d.changes, vec![Change::LayoutChanged]);
        assert!(!d.is_destructive());

        let named = schema(json!({"slug": "posts", "fields": [
            {"type": "tabs", "tabs": [{"name": "content", "label": "Content", "fields": [
                {"name": "title", "type": "text"}, {"name": "body", "type": "textarea"}
            ]}]}
        ]}));
        let d = diff(&old, &named, &Renames::new()).unwrap();
        assert!(
            d.is_destructive(),
            "a named tab nests data, so title/body move: {:?}",
            d.changes
        );
    }
    #[test]
    fn switching_between_relationship_and_upload_keeps_links() {
        let id = "0199d5c4-0000-7000-8000-00000000000a";
        let field = |kind: &str, to: Value| {
            schema(json!({"slug": "m", "fields": [{"name": "l", "type": kind, "relationTo": to}]}))
        };
        let rel = field("relationship", json!("media"));
        let up = field("upload", json!("media"));
        for (a, b) in [(&rel, &up), (&up, &rel)] {
            let d = diff(a, b, &Renames::new()).unwrap();
            assert_eq!(d.changes, vec![Change::OptionsChanged { path: "l".into() }]);
            assert!(!d.is_destructive());
        }
        // A kind change that also changes targets reshapes links as a same-kind change does.
        let both = field("upload", json!(["media", "files"]));
        let d = diff(&rel, &both, &Renames::new()).unwrap();
        assert_eq!(
            d.changes,
            vec![
                Change::Relinked {
                    path: "l".into(),
                    from: "media".into(),
                    to: "media, files".into()
                },
                Change::OptionsChanged { path: "l".into() }
            ]
        );
        let mut doc = json!({"l": id}).as_object().unwrap().clone();
        assert!(!relink(&[], &mut doc, &d.links));
        assert_eq!(doc["l"], json!({"relationTo": "media", "value": id}));
    }

    #[test]
    fn relationship_target_changes_carry_links_across() {
        let id = "0199d5c4-0000-7000-8000-00000000000a";
        let rel = |to: Value, many: bool| {
            schema(
                json!({"slug": "m", "fields": [{"name": "l", "type": "relationship", "relationTo": to, "hasMany": many}]}),
            )
        };
        let one = rel(json!("posts"), false);
        let both = rel(json!(["posts", "pages"]), false);
        let pages_only = rel(json!(["pages"]), false);

        // One → several including the old target: every link survives, wrapped.
        let d = diff(&one, &both, &Renames::new()).unwrap();
        assert_eq!(
            d.changes,
            vec![Change::Relinked {
                path: "l".into(),
                from: "posts".into(),
                to: "posts, pages".into()
            }]
        );
        assert!(!d.is_destructive());
        let mut doc = json!({"l": id}).as_object().unwrap().clone();
        assert!(!relink(&[], &mut doc, &d.links), "nothing is lost");
        assert_eq!(doc["l"], json!({"relationTo": "posts", "value": id}));

        // Several → one: links to the remaining target unwrap, others are cleared.
        let d = diff(&both, &one, &Renames::new()).unwrap();
        assert!(d.is_destructive());
        let mut kept = json!({"l": {"relationTo": "posts", "value": id}})
            .as_object()
            .unwrap()
            .clone();
        assert!(!relink(&[], &mut kept, &d.links));
        assert_eq!(kept["l"], id);
        let mut dropped = json!({"l": {"relationTo": "pages", "value": id}})
            .as_object()
            .unwrap()
            .clone();
        assert!(relink(&[], &mut dropped, &d.links));
        assert!(dropped.get("l").is_none());

        // Several → fewer: only links to the removed collection go.
        let d = diff(&both, &pages_only, &Renames::new()).unwrap();
        assert!(d.is_destructive());
        let mut doc = json!({"l": {"relationTo": "posts", "value": id}})
            .as_object()
            .unwrap()
            .clone();
        assert!(relink(&[], &mut doc, &d.links));

        // Several → more is an option change with nothing to convert.
        let d = diff(&pages_only, &both, &Renames::new()).unwrap();
        assert_eq!(d.changes, vec![Change::OptionsChanged { path: "l".into() }]);
        assert!(d.links.is_empty());

        // Lists convert element by element.
        let many_one = rel(json!("posts"), true);
        let many_both = rel(json!(["posts", "pages"]), true);
        let d = diff(&many_both, &many_one, &Renames::new()).unwrap();
        let mut doc = json!({"l": [{"relationTo": "posts", "value": id}, {"relationTo": "pages", "value": id}]}).as_object().unwrap().clone();
        assert!(relink(&[], &mut doc, &d.links));
        assert_eq!(doc["l"], json!([id]));
    }

    fn pages(blocks: Value) -> CollectionSchema {
        schema(
            json!({"slug": "pages", "fields": [{"name": "layout", "type": "blocks", "blocks": blocks}]}),
        )
    }

    #[test]
    fn narrowing_features_in_use_is_refused() {
        const ID: &str = "0199d5c4-0000-7000-8000-000000000001";
        let cta = json!({"slug": "cta", "fields": [
            {"name": "label", "type": "text"},
            {"name": "gone", "type": "text"},
            {"name": "who", "type": "relationship", "relationTo": "authors"}
        ]});
        let quote = json!({"slug": "quote", "fields": [{"name": "label", "type": "text"}]});
        let body = |options: Value| {
            let mut f = json!({"name": "body", "type": "richText"});
            f.as_object_mut()
                .unwrap()
                .extend(options.as_object().unwrap().clone());
            schema(json!({"slug": "pages", "fields": [f]}))
        };
        let text = |content: Value| json!({"body": {"type": "doc", "content": content}});
        let table = json!({"type": "table", "content": [{"type": "tableRow", "content": [
            {"type": "tableCell", "content": [{"type": "paragraph"}]}
        ]}]});
        let rule = json!({"type": "horizontalRule"});
        // Every document still using what's dropped, by the path validation names.
        let invalid = |new: &CollectionSchema, renames: &Renames, docs: &[Value]| {
            let mut out = Vec::new();
            for doc in docs {
                let migrated = migrate_document(&new.fields, renames, doc.as_object().unwrap());
                if let Err(errors) =
                    crate::validate::validate_document(&new.fields, &json!({}), Some(&migrated))
                {
                    out.push((errors[0].path.clone(), errors[0].message.clone()));
                }
            }
            out
        };

        // Like dropping a select option: an option change, refused while documents use it.
        let all = body(json!({}));
        let no_table = body(json!({"features": ["horizontalRule", "heading"]}));
        let d = diff(&all, &no_table, &Renames::new()).unwrap();
        assert_eq!(
            d.changes,
            [Change::OptionsChanged {
                path: "body".into()
            }]
        );
        let docs = [
            text(json!([rule.clone()])),
            text(json!([rule.clone(), table.clone()])),
        ];
        for doc in &docs {
            let migrated =
                migrate_document(&no_table.fields, &Renames::new(), doc.as_object().unwrap());
            assert_eq!(
                Value::Object(migrated),
                *doc,
                "text is never silently changed"
            );
        }
        assert_eq!(
            invalid(&no_table, &Renames::new(), &docs),
            [(
                "body.content.1".to_owned(),
                "the `table` feature isn't turned on for this field".to_owned()
            )]
        );
        // So is narrowing what links may point at.
        let links = |to: Value| body(json!({ "relationTo": to }));
        let link =
            text(json!([{"type": "relationship", "attrs": {"relationTo": "posts", "value": ID}}]));
        let d = diff(
            &links(json!(["posts", "pages"])),
            &links(json!(["pages"])),
            &Renames::new(),
        )
        .unwrap();
        assert_eq!(
            d.changes,
            [Change::OptionsChanged {
                path: "body".into()
            }]
        );
        assert_eq!(
            invalid(
                &links(json!(["pages"])),
                &Renames::new(),
                &[link.clone(), text(json!([]))]
            ),
            [(
                "body.content.0.attrs.relationTo".to_owned(),
                "can't link to `posts`; expected one of: pages".to_owned()
            )]
        );

        // Block types are matched by slug, as in a blocks field.
        let blocks = |types: Value| body(json!({ "blocks": types }));
        let node = |t: &str, fields: Value| {
            let id = if t == "cta" {
                ID
            } else {
                "0199d5c4-0000-7000-8000-000000000002"
            };
            json!({"type": "block", "attrs": {"blockType": t, "id": id, "fields": fields}})
        };
        let both = blocks(json!([cta, quote]));
        let d = diff(&both, &blocks(json!([cta])), &Renames::new()).unwrap();
        assert_eq!(
            d.changes,
            [Change::Removed {
                path: "body.quote".into(),
                kind: "block"
            }]
        );
        assert!(d.is_destructive());
        assert_eq!(
            invalid(
                &blocks(json!([cta])),
                &Renames::new(),
                &[text(json!([node("quote", json!({"label": "q"}))]))]
            ),
            [(
                "body.content.0.attrs.blockType".to_owned(),
                "expected one of: cta".to_owned()
            )]
        );
        // A rename inside one type moves that type's nodes only; a removed field goes, a
        // new default arrives, and a widened link is reshaped.
        let changed = blocks(json!([
            {"slug": "cta", "fields": [
                {"name": "title", "type": "text"},
                {"name": "who", "type": "relationship", "relationTo": ["authors", "posts"]},
                {"name": "tone", "type": "text", "default": "calm"}
            ]},
            quote
        ]));
        let r = renames(&[("body.cta.label", "title")]);
        let d = diff(&both, &changed, &r).unwrap();
        assert_eq!(
            d.changes,
            [
                Change::Renamed {
                    from: "body.cta.label".into(),
                    to: "body.cta.title".into()
                },
                Change::Removed {
                    path: "body.cta.gone".into(),
                    kind: "text"
                },
                Change::Relinked {
                    path: "body.cta.who".into(),
                    from: "authors".into(),
                    to: "authors, posts".into()
                },
                Change::Added {
                    path: "body.cta.tone".into(),
                    kind: "text"
                },
            ]
        );
        let stored = text(json!([
            {"type": "blockquote", "content": [node("cta", json!({"label": "c", "gone": "g", "who": ID}))]},
            node("quote", json!({"label": "q"}))
        ]));
        let mut migrated = migrate_document(&changed.fields, &r, stored.as_object().unwrap());
        assert!(!relink(changed.data(), &mut migrated, &d.links));
        assert_eq!(
            Value::Object(migrated.clone()),
            text(json!([
                {"type": "blockquote", "content": [node("cta", json!({
                    "title": "c", "tone": "calm", "who": {"relationTo": "authors", "value": ID}
                }))]},
                node("quote", json!({"label": "q"}))
            ]))
        );
        assert_eq!(
            crate::validate::validate_document(&changed.fields, &json!({}), Some(&migrated)).err(),
            None
        );

        // Rich text and other kinds don't turn into each other.
        let d = diff(
            &all,
            &schema(json!({"slug": "pages", "fields": [{"name": "body", "type": "json"}]})),
            &Renames::new(),
        )
        .unwrap();
        assert_eq!(
            d.changes,
            [Change::TypeChanged {
                path: "body".into(),
                from: "richText",
                to: "json"
            }]
        );
        let d = diff(
            &schema(json!({"slug": "pages", "fields": [{"name": "body", "type": "blocks", "blocks": [cta]}]})),
            &blocks(json!([cta])),
            &Renames::new(),
        )
        .unwrap();
        assert_eq!(
            d.changes,
            [Change::TypeChanged {
                path: "body".into(),
                from: "blocks",
                to: "richText"
            }]
        );
    }

    #[test]
    fn removing_a_block_type_in_use_is_refused() {
        let hero = json!({"slug": "hero", "fields": [{"name": "heading", "type": "text"}]});
        let quote = json!({"slug": "quote", "fields": [{"name": "heading", "type": "text"}]});
        let both = pages(json!([hero, quote]));
        let hero_only = pages(json!([hero]));

        // Like any removed field: destructive, and every document still using it is counted.
        let d = diff(&both, &hero_only, &Renames::new()).unwrap();
        assert_eq!(
            d.changes,
            vec![Change::Removed {
                path: "layout.quote".into(),
                kind: "block"
            }]
        );
        assert!(d.is_destructive());
        let docs = [
            json!({"layout": [{"id": "0199d5c4-0000-7000-8000-000000000001", "blockType": "hero", "heading": "a"}]}),
            json!({"layout": [
                {"id": "0199d5c4-0000-7000-8000-000000000002", "blockType": "hero", "heading": "b"},
                {"id": "0199d5c4-0000-7000-8000-000000000003", "blockType": "quote", "heading": "c"}
            ]}),
        ];
        let mut invalid = Vec::new();
        for doc in &docs {
            let migrated =
                migrate_document(&hero_only.fields, &Renames::new(), doc.as_object().unwrap());
            assert_eq!(
                Value::Object(migrated.clone()),
                *doc,
                "rows are never silently dropped"
            );
            if let Err(errors) =
                crate::validate::validate_document(&hero_only.fields, &json!({}), Some(&migrated))
            {
                invalid.push(errors[0].path.clone());
            }
        }
        assert_eq!(invalid, ["layout.1.blockType"]);

        // Adding a block type, or a field to one, loses nothing.
        let cta = json!({"slug": "cta", "fields": [{"name": "label", "type": "text"}]});
        let d = diff(&hero_only, &pages(json!([hero, cta])), &Renames::new()).unwrap();
        assert_eq!(
            d.changes,
            vec![Change::Added {
                path: "layout.cta".into(),
                kind: "block"
            }]
        );
        assert!(!d.is_destructive());
        let wider = pages(json!([{"slug": "hero", "fields": [
            {"name": "heading", "type": "text"}, {"name": "sub", "type": "text", "default": "s"}
        ]}]));
        let d = diff(&hero_only, &wider, &Renames::new()).unwrap();
        assert_eq!(
            d.changes,
            vec![Change::Added {
                path: "layout.hero.sub".into(),
                kind: "text"
            }]
        );
        assert!(!d.is_destructive());

        // A rename inside one block type moves that type's rows only.
        let renamed = pages(json!([
            {"slug": "hero", "fields": [{"name": "title", "type": "text"}]},
            quote
        ]));
        let r = renames(&[("layout.hero.heading", "title")]);
        assert_eq!(
            diff(&both, &renamed, &r).unwrap().changes,
            vec![Change::Renamed {
                from: "layout.hero.heading".into(),
                to: "layout.hero.title".into()
            }]
        );
        let out = migrate_document(&renamed.fields, &r, docs[1].as_object().unwrap());
        assert_eq!(out["layout"][0]["title"], "b");
        assert!(out["layout"][0].get("heading").is_none());
        assert_eq!(out["layout"][1]["heading"], "c");
        assert_eq!(
            out["layout"][1]["id"],
            "0199d5c4-0000-7000-8000-000000000003"
        );
        assert_eq!(
            diff(
                &both,
                &renamed,
                &renames(&[("layout.nope.heading", "title")])
            )
            .unwrap_err()
            .to_string(),
            "can't rename `layout.nope.heading`: there's no such field"
        );
    }

    #[test]
    fn block_changes_touch_one_block_type() {
        let both = pages(json!([
            {"slug": "hero", "fields": [{"name": "heading", "type": "text"}, {"name": "note", "type": "text"}]},
            {"slug": "quote", "fields": [{"name": "note", "type": "text"}]}
        ]));
        // `note` goes from hero only; quote rows keep theirs.
        let fewer = pages(json!([
            {"slug": "hero", "fields": [{"name": "heading", "type": "text"}]},
            {"slug": "quote", "fields": [{"name": "note", "type": "text"}]}
        ]));
        assert_eq!(
            diff(&both, &fewer, &Renames::new()).unwrap().changes,
            vec![Change::Removed {
                path: "layout.hero.note".into(),
                kind: "text"
            }]
        );
        let doc = json!({"layout": [
            {"id": "0199d5c4-0000-7000-8000-000000000001", "blockType": "hero", "heading": "h", "note": "n1"},
            {"id": "0199d5c4-0000-7000-8000-000000000002", "blockType": "quote", "note": "n2"}
        ]});
        assert_eq!(
            Value::Object(migrate_document(
                &fewer.fields,
                &Renames::new(),
                doc.as_object().unwrap()
            )),
            json!({"layout": [
                {"id": "0199d5c4-0000-7000-8000-000000000001", "blockType": "hero", "heading": "h"},
                {"id": "0199d5c4-0000-7000-8000-000000000002", "blockType": "quote", "note": "n2"}
            ]})
        );

        // A block type is matched by slug, so it can't be renamed.
        let banner = pages(json!([
            {"slug": "banner", "fields": [{"name": "heading", "type": "text"}, {"name": "note", "type": "text"}]},
            {"slug": "quote", "fields": [{"name": "note", "type": "text"}]}
        ]));
        assert_eq!(
            diff(&both, &banner, &renames(&[("layout.hero", "banner")]))
                .unwrap_err()
                .to_string(),
            "can't rename `layout.hero`: there's no such field"
        );

        // Blocks inside a block row: renames, prunes and kept rows follow each level's type.
        let nested = |inner: Value| {
            pages(json!([{"slug": "section", "fields": [
                {"name": "items", "type": "blocks", "blocks": inner}
            ]}]))
        };
        let old = nested(json!([
            {"slug": "a", "fields": [{"name": "x", "type": "text"}, {"name": "gone", "type": "text"}]},
            {"slug": "b", "fields": [{"name": "x", "type": "text"}]}
        ]));
        let new = nested(json!([
            {"slug": "a", "fields": [{"name": "y", "type": "text"}]},
            {"slug": "b", "fields": [{"name": "x", "type": "text"}]}
        ]));
        let r = renames(&[("layout.section.items.a.x", "y")]);
        let d = diff(&old, &new, &r).unwrap();
        assert_eq!(
            d.changes,
            vec![
                Change::Renamed {
                    from: "layout.section.items.a.x".into(),
                    to: "layout.section.items.a.y".into()
                },
                Change::Removed {
                    path: "layout.section.items.a.gone".into(),
                    kind: "text"
                },
            ]
        );
        let doc = json!({"layout": [{"id": "0199d5c4-0000-7000-8000-000000000001", "blockType": "section", "items": [
            {"id": "0199d5c4-0000-7000-8000-000000000002", "blockType": "a", "x": "1", "gone": "g"},
            {"id": "0199d5c4-0000-7000-8000-000000000003", "blockType": "b", "x": "2"}
        ]}]});
        assert_eq!(
            Value::Object(migrate_document(&new.fields, &r, doc.as_object().unwrap())),
            json!({"layout": [{"id": "0199d5c4-0000-7000-8000-000000000001", "blockType": "section", "items": [
                {"id": "0199d5c4-0000-7000-8000-000000000002", "blockType": "a", "y": "1"},
                {"id": "0199d5c4-0000-7000-8000-000000000003", "blockType": "b", "x": "2"}
            ]}]})
        );
    }

    #[test]
    fn links_inside_blocks_relink_by_block_type() {
        let id = "0199d5c4-0000-7000-8000-00000000000a";
        let page = |to: Value| {
            pages(json!([
                {"slug": "card", "fields": [{"name": "l", "type": "relationship", "relationTo": to}]},
                {"slug": "other", "fields": [{"name": "l", "type": "relationship", "relationTo": "posts"}]}
            ]))
        };
        let d = diff(
            &page(json!("posts")),
            &page(json!(["posts", "pages"])),
            &Renames::new(),
        )
        .unwrap();
        assert_eq!(d.links[0].path, "layout.card.l");
        let new = page(json!(["posts", "pages"]));
        let mut doc = json!({"layout": [
            {"blockType": "card", "l": id}, {"blockType": "other", "l": id}
        ]})
        .as_object()
        .unwrap()
        .clone();
        assert!(!relink(&new.fields, &mut doc, &d.links));
        assert_eq!(
            doc["layout"][0]["l"],
            json!({"relationTo": "posts", "value": id})
        );
        assert_eq!(
            doc["layout"][1]["l"], id,
            "the other block type's field is untouched"
        );
    }

    #[test]
    fn upload_node_fields_change_by_collection() {
        let id = "0199d5c4-0000-7000-8000-00000000000a";
        let page = |collections: Value| {
            schema(
                json!({"slug": "pages", "fields": [{"name": "body", "type": "richText",
                "relationTo": ["media", "docs"], "upload": {"collections": collections}}]}),
            )
        };
        let old = page(json!({
            "media": {"fields": [
                {"name": "caption", "type": "text"},
                {"name": "gone", "type": "text"},
                {"name": "by", "type": "relationship", "relationTo": "posts"}
            ]},
            "docs": {"fields": [{"name": "caption", "type": "text"}]}
        }));
        let new = page(json!({"media": {"fields": [
            {"name": "alt_text", "type": "text"},
            {"name": "by", "type": "relationship", "relationTo": ["posts", "pages"]},
            {"name": "added", "type": "text", "default": "a"}
        ]}}));
        let r = renames(&[("body.@media.caption", "alt_text")]);
        let d = diff(&old, &new, &r).unwrap();
        // Each collection's node fields are compared on their own, not as the field's options.
        assert_eq!(
            d.changes,
            vec![
                Change::Removed {
                    path: "body.@docs".into(),
                    kind: "upload"
                },
                Change::Renamed {
                    from: "body.@media.caption".into(),
                    to: "body.@media.alt_text".into()
                },
                Change::Removed {
                    path: "body.@media.gone".into(),
                    kind: "text"
                },
                Change::Relinked {
                    path: "body.@media.by".into(),
                    from: "posts".into(),
                    to: "posts, pages".into()
                },
                Change::Added {
                    path: "body.@media.added".into(),
                    kind: "text"
                },
            ]
        );
        assert!(
            diff(&new, &old, &Renames::new())
                .unwrap()
                .changes
                .contains(&Change::Added {
                    path: "body.@docs".into(),
                    kind: "upload"
                })
        );
        let file = |to: &str, fields: Value| json!({"type": "upload", "attrs": {"relationTo": to, "value": id, "fields": fields}});
        // A block node of a type named like a collection is left alone.
        let doc = json!({"body": {"type": "doc", "content": [
            {"type": "blockquote", "content": [file("media", json!({"caption": "c", "gone": "g", "by": id}))]},
            file("docs", json!({"caption": "d"})),
            {"type": "block", "attrs": {"blockType": "media", "fields": {"caption": "b"}}}
        ]}});
        let mut migrated = migrate_document(&new.fields, &r, doc.as_object().unwrap());
        assert!(!relink(&new.fields, &mut migrated, &d.links));
        assert_eq!(
            Value::Object(migrated),
            json!({"body": {"type": "doc", "content": [
                {"type": "blockquote", "content": [file("media", json!({"alt_text": "c",
                    "by": {"relationTo": "posts", "value": id}, "added": "a"}))]},
                file("docs", json!({"caption": "d"})),
                {"type": "block", "attrs": {"blockType": "media", "fields": {"caption": "b"}}}
            ]}})
        );
    }

    #[test]
    fn has_many_toggles_and_option_changes_on_relationships() {
        let id = "0199d5c4-0000-7000-8000-00000000000a";
        let id2 = "0199d5c4-0000-7000-8000-00000000000b";
        let rel = |to: Value, many: bool, required: bool| {
            schema(json!({"slug": "m", "fields": [
                {"name": "l", "type": "relationship", "relationTo": to, "hasMany": many, "required": required}
            ]}))
        };
        // One link → a list: lossless, the value is wrapped in a list.
        let d = diff(
            &rel(json!("posts"), false, false),
            &rel(json!("posts"), true, false),
            &Renames::new(),
        )
        .unwrap();
        assert!(
            matches!(d.changes.as_slice(), [Change::Relinked { .. }]),
            "{:?}",
            d.changes
        );
        let mut doc = json!({"l": id}).as_object().unwrap().clone();
        assert!(!relink(&[], &mut doc, &d.links));
        assert_eq!(doc["l"], json!([id]));

        // A list → one link: the first link is kept, the rest are cleared.
        let d = diff(
            &rel(json!("posts"), true, false),
            &rel(json!("posts"), false, false),
            &Renames::new(),
        )
        .unwrap();
        assert!(d.is_destructive());
        let mut doc = json!({"l": [id, id2]}).as_object().unwrap().clone();
        assert!(relink(&[], &mut doc, &d.links));
        assert_eq!(doc["l"], id);

        // A target change and an option change are both reported.
        let d = diff(
            &rel(json!("posts"), false, false),
            &rel(json!("pages"), false, true),
            &Renames::new(),
        )
        .unwrap();
        assert!(
            d.changes
                .contains(&Change::OptionsChanged { path: "l".into() }),
            "{:?}",
            d.changes
        );
        assert!(
            d.changes
                .iter()
                .any(|c| matches!(c, Change::Retargeted { .. }))
        );

        // Malformed values are left for validation, and aren't counted as cleared links.
        let d = diff(
            &rel(json!(["posts", "pages"]), false, false),
            &rel(json!("posts"), false, false),
            &Renames::new(),
        )
        .unwrap();
        let mut doc = json!({"l": {"value": id}}).as_object().unwrap().clone();
        assert!(!relink(&[], &mut doc, &d.links));
        assert_eq!(doc["l"], json!({"value": id}));
        let d = diff(
            &rel(json!("posts"), false, false),
            &rel(json!("pages"), false, false),
            &Renames::new(),
        )
        .unwrap();
        let mut doc = json!({"l": null}).as_object().unwrap().clone();
        assert!(!relink(&[], &mut doc, &d.links), "null isn't a link");
    }

    #[test]
    fn upload_change_is_reported() {
        let media = |upload: Value| {
            schema(json!({"slug": "media", "upload": upload, "fields": [
                {"name": "alt", "type": "text"}]}))
        };
        let changes = |old: &CollectionSchema, new: &CollectionSchema| {
            diff(old, new, &Renames::new()).unwrap().changes
        };
        let one = media(json!({"imageSizes": [{"name": "thumbnail", "width": 400}]}));
        let two = media(json!({"imageSizes": [{"name": "thumbnail", "width": 400},
            {"name": "card", "width": 768}]}));
        let c = changes(&one, &two);
        assert!(
            c.contains(&Change::UploadChanged {
                sizes: true,
                focal_point: false,
                removed: false
            }),
            "{c:?}"
        );
        assert!(
            c.contains(&Change::Added {
                path: "sizes.card".into(),
                kind: "group"
            }),
            "{c:?}"
        );
        let c = changes(
            &one,
            &media(json!({"imageSizes": [{"name": "thumbnail", "width": 400}],
            "focalPoint": false})),
        );
        // Turning the focal point off takes its fields, and their values, with it.
        assert_eq!(
            c,
            [
                Change::Removed {
                    path: "focalX".into(),
                    kind: "number"
                },
                Change::Removed {
                    path: "focalY".into(),
                    kind: "number"
                },
                Change::UploadChanged {
                    sizes: false,
                    focal_point: true,
                    removed: false
                }
            ]
        );
        // Every option sizes are made with remakes them.
        for option in [
            json!({"withMetadata": true}),
            json!({"constructorOptions": {"limitInputPixels": 1000}}),
        ] {
            let mut upload = json!({"imageSizes": [{"name": "thumbnail", "width": 400}]});
            upload
                .as_object_mut()
                .unwrap()
                .extend(option.as_object().unwrap().clone());
            assert_eq!(
                changes(&one, &media(upload)),
                [Change::UploadChanged {
                    sizes: true,
                    focal_point: false,
                    removed: false
                }],
                "{option}"
            );
        }
        // Other upload options change no stored data. Those shaping the original at upload
        // change no size either: sizes are made from the original as stored.
        for option in [
            json!({"mimeTypes": ["image/*"], "staticDir": "pictures"}),
            json!({"formatOptions": {"format": "webp"}}),
            json!({"resizeOptions": {"width": 100}}),
            json!({"trimOptions": {"threshold": 10}}),
            json!({"constructorOptions": {"failOn": "none"}}),
        ] {
            let mut upload = json!({"imageSizes": [{"name": "thumbnail", "width": 400}]});
            upload
                .as_object_mut()
                .unwrap()
                .extend(option.as_object().unwrap().clone());
            assert_eq!(
                changes(&one, &media(upload)),
                [Change::CollectionOptionsChanged],
                "{option}"
            );
        }
        // Turning uploads off removes the built-in fields too.
        let off = media(Value::Bool(false));
        let d = diff(&one, &off, &Renames::new()).unwrap();
        assert!(d.changes.contains(&Change::UploadChanged {
            sizes: true,
            focal_point: true,
            removed: true
        }));
        assert!(d.changes.contains(&Change::Removed {
            path: "filename".into(),
            kind: "text"
        }));
        assert!(
            d.changes
                .contains(&Change::VirtualRemoved { path: "url".into() })
        );
        assert!(d.is_destructive());
        // A stored `url` that becomes the built-in one loses what it stored.
        let own_url = schema(json!({"slug": "media", "fields": [{"name": "url", "type": "text"}]}));
        let with_upload = schema(json!({"slug": "media", "upload": true,
            "fields": [{"name": "url", "type": "text"}]}));
        assert!(
            changes(&own_url, &with_upload).contains(&Change::TypeChanged {
                path: "url".into(),
                from: "text",
                to: "virtual"
            })
        );
        assert_eq!(changes(&one, &one), []);
    }

    #[test]
    fn holds_value_ignores_empty_values() {
        let fields = schema(json!({"slug": "posts", "fields": [
            {"name": "a", "type": "text"},
            {"name": "seo", "type": "group", "fields": [{"name": "title", "type": "text"}]},
            {"name": "items", "type": "array", "fields": [{"name": "label", "type": "text"}]},
            {"name": "layout", "type": "blocks", "blocks": [
                {"slug": "hero", "fields": [{"name": "heading", "type": "text"}]},
                {"slug": "text", "fields": [{"name": "heading", "type": "text"}]}
            ]},
            {"name": "body", "type": "richText", "relationTo": ["media"],
                "upload": {"collections": {"media": {"fields": [{"name": "caption", "type": "text"}]}}}}
        ]}))
        .fields;
        let holds = |doc: Value, path: &str| holds_value(&fields, doc.as_object().unwrap(), path);
        for empty in [json!(null), json!(""), json!([])] {
            assert!(!holds(json!({"a": empty}), "a"), "{empty}");
        }
        assert!(!holds(json!({}), "a"));
        assert!(holds(json!({"a": 0}), "a"));
        assert!(holds(json!({"a": false}), "a"));
        assert!(holds(json!({"seo": {"title": "t"}}), "seo.title"));
        assert!(!holds(json!({"seo": {"title": ""}}), "seo.title"));
        assert!(holds(
            json!({"items": [{"label": ""}, {"label": "x"}]}),
            "items.label"
        ));
        let layout = json!({"layout": [{"blockType": "text", "heading": "h"}]});
        assert!(!holds(layout.clone(), "layout.hero"));
        assert!(!holds(layout.clone(), "layout.hero.heading"));
        assert!(holds(layout.clone(), "layout.text"));
        assert!(holds(layout, "layout.text.heading"));
        let file = |caption: &str| {
            json!({"body": {"type": "doc", "content": [{"type": "upload",
            "attrs": {"relationTo": "media", "value": "0199d5c4-0000-7000-8000-00000000000a",
                "fields": {"caption": caption}}}]}})
        };
        assert!(holds(file("c"), "body.@media.caption"));
        assert!(!holds(file(""), "body.@media.caption"));
    }

    #[test]
    fn error_under_maps_rows_to_the_change_path() {
        let fields = schema(json!({"slug": "posts", "fields": [
            {"name": "items", "type": "array", "fields": [{"name": "label", "type": "text"}]},
            {"name": "layout", "type": "blocks", "blocks": [
                {"slug": "hero", "fields": [{"name": "heading", "type": "number"}]},
                {"slug": "text", "fields": [{"name": "heading", "type": "text"}]}
            ]},
            {"name": "body", "type": "richText", "blocks": [
                {"slug": "quote", "fields": [{"name": "by", "type": "number"}]}
            ]}
        ]}))
        .fields;
        let under = |doc: Value, error: &str, path: &str| {
            error_under(&fields, doc.as_object().unwrap(), error, path)
        };
        let items = json!({"items": [{}, {}, {"label": 1}]});
        assert!(under(items.clone(), "items.2.label", "items.label"));
        assert!(under(items.clone(), "items.2.label", "items"));
        assert!(!under(items, "items.2.label", "items.lab"));
        let row = |t: &str| json!({"layout": [{"blockType": t, "heading": "h"}]});
        assert!(under(
            row("hero"),
            "layout.0.heading",
            "layout.hero.heading"
        ));
        assert!(!under(
            row("text"),
            "layout.0.heading",
            "layout.hero.heading"
        ));
        let quote = json!({"body": {"type": "doc", "content": [
            {"type": "paragraph"},
            {"type": "block", "attrs": {"blockType": "quote", "fields": {"by": "x"}}}
        ]}});
        assert!(under(
            quote,
            "body.content.1.attrs.fields.by",
            "body.quote.by"
        ));
        let media = schema(
            json!({"slug": "posts", "fields": [{"name": "body", "type": "richText",
            "relationTo": ["media"], "upload": {"collections": {"media": {"fields": [
                {"name": "caption", "type": "number"}
            ]}}}}]}),
        )
        .fields;
        let file = json!({"body": {"type": "doc", "content": [{"type": "upload", "attrs": {
            "relationTo": "media", "value": "0199d5c4-0000-7000-8000-00000000000a",
            "fields": {"caption": "c"}}}]}});
        let file = file.as_object().unwrap();
        let at = "body.content.0.attrs.fields.caption";
        assert!(error_under(&media, file, at, "body.@media.caption"));
        assert!(!error_under(&media, file, at, "body.@docs.caption"));
    }

    #[test]
    fn a_block_type_swapped_for_a_reference_to_it_changes_nothing() {
        let fields = json!([{"name": "label", "type": "text"}]);
        let cta = schema(json!({"slug": "cta", "kind": "block", "fields": fields}));
        let l = |s: &str| (s == "cta").then_some(&cta);
        let page = |block: Value| {
            schema(json!({"slug": "pages", "fields": [
                {"name": "layout", "type": "blocks", "blocks": [block]}
            ]}))
        };
        let inline = page(json!({"slug": "cta", "fields": fields}))
            .expand(l)
            .unwrap();
        let reffed = page(json!({"blockRef": "cta"})).expand(l).unwrap();
        assert!(diff(&inline, &reffed, &Renames::new()).unwrap().is_empty());
        assert!(diff(&reffed, &inline, &Renames::new()).unwrap().is_empty());
    }
}
