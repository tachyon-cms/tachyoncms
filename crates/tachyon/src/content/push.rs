//! Push: one local file read into the fields a document is written with (spec D4).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value, json};
use tachyon_core::publish;
use tachyon_core::schema::{Field, FieldKind, RelationTo, data_fields};
use tachyon_core::{is_slug, normalize_date_time, richtext, slugify};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use super::files::{self, Entry, Walk};
use super::{Remote, Site, draft_param, front_matter};
use crate::client::{self, Client, Exit, Failure, Fatal, Method};

/// What `users` (the auth collection) gets instead of a push (spec D3).
pub const NO_USERS: &str = "users can't be pushed: passwords can't travel in files";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Draft,
    Published,
}

/// A document named by slug, still to be found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlugRef {
    /// Where its id goes (`author`, `related.1`, `editor.value`); for a link inside rich
    /// text, the rich text field, which stays Markdown.
    pub at: String,
    pub collection: String,
    pub slug: String,
    /// The line of the file it's on, for a link inside the body.
    pub line: Option<usize>,
    /// It's inside rich text, which the server resolves: nothing is written at `at`.
    pub rich: bool,
}

/// One file, read.
#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub collection: String,
    pub file: PathBuf,
    pub id: Option<Uuid>,
    /// The slug field's value, or the file name's.
    pub slug: Option<String>,
    pub slug_from_name: bool,
    pub fields: Map<String, Value>,
    pub refs: Vec<SlugRef>,
    pub body_field: Option<String>,
    pub status: Option<Status>,
    pub published: Option<Map<String, Value>>,
}

const STATUS: &str = "status is set by publishing; rename the field";

const LOCAL_FILES: &str = "local files are uploaded in a later release";

/// Reads a scalar as the string written, for the CLI's own keys and `id`.
const TEXT: FieldKind = FieldKind::Slug { from: None };

/// `file` (relative to the push folder; `src` is its text) as the input of a document in
/// `collection`, or a `globals/` file as its global's. Checked whole before any request:
/// every error is listed. Fields are those `site` says the key can read.
pub fn read_document(
    site: &Site,
    collection: &str,
    file: &Path,
    src: &str,
) -> Result<Input, Vec<String>> {
    if collection == "users" {
        return Err(vec![NO_USERS.into()]);
    }
    // NFC, so a name macOS spelled decomposed is the slug its letters spell; errors quote
    // the name as it is on disk, so it can be found
    let on_disk = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let stem: String = on_disk.nfc().collect();
    let stem = stem.as_str();
    let ext = file.extension().and_then(|s| s.to_str()).unwrap_or("");
    let global = collection == "globals";
    let (remote, name) = if global {
        (site.globals.get(stem), on_disk)
    } else {
        (site.collections.get(collection), collection)
    };
    let Some(remote) = remote else {
        let what = if global { "a global" } else { "a collection" };
        return Err(vec![format!("{} isn't {what} you can read", q(name))]);
    };
    // The key reads a field when its access entry says so, or, where the entry lists no
    // fields, when the schema the key was shown has it.
    let readable = |k: &str| {
        remote.schema.data().iter().find(|f| {
            f.name == k
                && remote
                    .access
                    .get("fields")
                    .is_none_or(|a| a[k]["read"] == true)
        })
    };

    let mut errors = Vec::new();
    let (entries, body, body_line) = match ext {
        "md" => {
            let split = front_matter::split(src).map_err(|e| vec![e])?;
            let mut entries = Vec::new();
            for (k, fm) in split.front.unwrap_or_default() {
                let kind = readable(&k).map_or(&TEXT, |f| &f.kind);
                match front_matter::typed(&fm, kind) {
                    Ok(v) => entries.push((k, v)),
                    Err(e) => errors.push(format!("{}: {e}", q(&k))),
                }
            }
            (entries, split.body, split.body_line)
        }
        "json" => match serde_json::from_str(src) {
            Ok(Strict(Value::Object(map))) => (map.into_iter().collect(), "", 1),
            Ok(_) => return Err(vec!["a .json document is one object".into()]),
            // a repeated key is a data error; anything else is the syntax
            Err(e) if e.is_data() => return Err(vec![e.to_string()]),
            Err(e) => return Err(vec![format!("isn't JSON: {e}")]),
        },
        _ => return Err(vec!["a document is a .md or .json file".into()]),
    };

    let mut input = Input {
        collection: collection.into(),
        file: file.into(),
        id: None,
        slug: None,
        slug_from_name: false,
        fields: Map::new(),
        refs: Vec::new(),
        body_field: None,
        status: None,
        published: None,
    };
    let mut pick = None;
    for (k, v) in entries {
        match k.as_str() {
            "id" => match v.as_str().and_then(uuid) {
                Some(id) => input.id = Some(id),
                None => errors.push("`id` isn't a UUID".into()),
            },
            "status" => errors.push(STATUS.into()),
            "createdAt" | "updatedAt" | "publishedAt" => {
                errors.push(format!("`{k}` is set by the server"))
            }
            "_status" => match v.as_str() {
                Some("draft") => input.status = Some(Status::Draft),
                Some("published") => input.status = Some(Status::Published),
                _ => errors.push("`_status` is draft or published".into()),
            },
            "_body" if ext == "md" => match v {
                Value::String(s) => pick = Some(s),
                _ => errors.push("`_body` names a rich text field".into()),
            },
            "_published" if ext == "json" => match v {
                Value::Object(m) => input.published = Some(m),
                _ => errors.push("`_published` is an object".into()),
            },
            _ if readable(&k).is_some() => {
                input.fields.insert(k, v);
            }
            _ if remote.schema.data().iter().any(|f| f.name == k) => {
                errors.push(format!("the key can't read {}", q(&k)))
            }
            _ => errors.push(format!("{} isn't a field of {name}", q(&k))),
        }
    }

    walk(
        remote.schema.data(),
        &mut input.fields,
        ("", ""),
        (&remote.access, name),
        &mut input.refs,
        &mut errors,
    );

    if !body.trim().is_empty() {
        let rich: Vec<&Field> = remote
            .schema
            .data()
            .iter()
            .filter(|f| matches!(f.kind, FieldKind::RichText { .. }) && readable(&f.name).is_some())
            .collect();
        let to = match (pick, rich.as_slice()) {
            (Some(p), _) => rich.iter().find(|f| f.name == p).copied().ok_or_else(|| {
                format!(
                    "`_body` names {}, which isn't a rich text field of {name}",
                    q(&p)
                )
            }),
            (None, [f]) => Ok(*f),
            (None, []) => Err(format!(
                "{name} has no rich text field, so the body has nowhere to go"
            )),
            (None, several) => Err(format!(
                "{name} has several rich text fields; pick one for the body with _body: {}",
                several
                    .iter()
                    .map(|f| f.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        };
        match to {
            Ok(f) if input.fields.contains_key(&f.name) => errors.push(format!(
                "`{}` is set twice: in front matter and by the body",
                f.name
            )),
            Ok(f) => {
                markdown(
                    &f.name,
                    &f.kind,
                    body,
                    Some(body_line),
                    &mut input.refs,
                    &mut errors,
                );
                input.fields.insert(f.name.clone(), as_markdown(body));
                input.body_field = Some(f.name.clone());
            }
            Err(e) => errors.push(e),
        }
    }

    if global {
        input.slug = Some(stem.into());
    } else if remote.schema.upload.is_none()
        // in an upload collection a slug field is just a field (spec D5, M7)
        && let Some(field) = remote.schema.slug_field()
    {
        match input.fields.get(&field.name) {
            Some(Value::String(s)) if is_slug(s) => input.slug = Some(s.clone()),
            Some(Value::String(s)) => {
                let fix = slugify(s);
                errors.push(match fix.is_empty() {
                    true => format!("{} isn't a slug", q(s)),
                    false => format!("{} isn't a slug; try {fix}", q(s)),
                });
            }
            Some(Value::Null) => errors.push(format!(
                "`{0}` can't be cleared: it names the document; remove `{0}:` to use the file name",
                field.name
            )),
            Some(_) => errors.push(format!(
                "`{}` is a slug: write it as text, like hello-world",
                field.name
            )),
            None if is_slug(stem) => {
                input.slug = Some(stem.into());
                input.slug_from_name = true;
                // a slug field the key can't read isn't sent
                if readable(&field.name).is_some() {
                    input.fields.insert(field.name.clone(), stem.into());
                }
            }
            None => {
                let fix = slugify(stem);
                let rename = match fix.is_empty() || fix == stem {
                    true => "rename the file".into(),
                    false => format!("rename the file to {fix}.{ext}"),
                };
                errors.push(format!(
                    "{} isn't a slug; {rename} or set {}:",
                    q(on_disk),
                    field.name
                ));
            }
        }
    }

    if errors.is_empty() {
        Ok(input)
    } else {
        Err(errors)
    }
}

/// `s` in backticks. It comes from the file, so it's escaped once, by [`shown`], when the
/// line it's in is printed.
fn q(s: &str) -> String {
    format!("`{s}`")
}

/// `s` with every character that could hide or fake text escaped: controls (`\n`,
/// `\u{7}`), every format character (Cf: bidi controls like U+202E, zero-width ones, the
/// BOM, tag characters), and the line and paragraph separators. A `\` is written `\\`, so
/// an escape can't be faked by text that spells one. Every line a push prints goes through
/// it once: file names and server text are untrusted.
pub fn shown(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.extend(c.escape_debug()),
            c if hides(c) => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
    }
    out
}

/// Unicode's format characters (Cf, as of 15.1), and the line (Zl) and paragraph (Zp)
/// separators. Hand-listed: the standard library has no general category, and a crate for
/// it isn't worth adding for one list.
fn hides(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}'
        | '\u{890}'..='\u{891}' | '\u{8e2}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
        | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206f}'
        | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{110bd}' | '\u{110cd}'
        | '\u{13430}'..='\u{1343f}' | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0001}' | '\u{e0020}'..='\u{e007f}')
}

fn as_markdown(src: &str) -> Value {
    json!({"format": "markdown", "value": src})
}

fn join(prefix: &str, name: &str) -> String {
    match prefix {
        "" => name.into(),
        _ => format!("{prefix}.{name}"),
    }
}

/// Reads the values in `obj` by their fields, at any depth: rich text strings become
/// Markdown, links named by slug become `SlugRef`s, and `media:` uploads become ids.
/// `(prefix, path)` is where `obj` is, with and without row indices (`rows.0`, `rows`);
/// `(access, name)` the key's access entry and the collection's name. Below the top level
/// (which `read_document` checks), keys go through `unread`: one that couldn't be read
/// back would never be seen to change.
fn walk(
    fields: &[Field],
    obj: &mut Map<String, Value>,
    (prefix, path): (&str, &str),
    (access, name): (&Value, &str),
    refs: &mut Vec<SlugRef>,
    errors: &mut Vec<String>,
) {
    let fields = data_fields(fields);
    for f in fields.iter() {
        let Some(v) = obj.get_mut(&f.name) else {
            continue;
        };
        let at = join(prefix, &f.name);
        let p = join(path, &f.name);
        match (&f.kind, v) {
            (FieldKind::Group { fields }, Value::Object(inner)) => {
                unread(fields, inner, (&at, &p), &[], (access, name), errors);
                walk(fields, inner, (&at, &p), (access, name), refs, errors)
            }
            (kind @ (FieldKind::Array { .. } | FieldKind::Blocks { .. }), Value::Array(rows)) => {
                for (i, row) in rows.iter_mut().enumerate() {
                    let Value::Object(inner) = row else { continue };
                    let at = format!("{at}.{i}");
                    let (fields, own) = match kind {
                        FieldKind::Array { fields, .. } => (fields.as_slice(), &[][..]),
                        // a row of no known type has no fields to check its keys against
                        _ => match inner.get("blockType").and_then(Value::as_str) {
                            Some(b) => match kind.block(b) {
                                Some(b) => {
                                    (b.fields.as_slice(), tachyon_core::schema::BLOCK_ROW_KEYS)
                                }
                                None => {
                                    errors.push(format!(
                                        "{}: {name} has no block {}",
                                        q(&format!("{at}.blockType")),
                                        q(b)
                                    ));
                                    continue;
                                }
                            },
                            None => {
                                errors.push(format!("{}: needs a blockType", q(&at)));
                                continue;
                            }
                        },
                    };
                    unread(fields, inner, (&at, &p), own, (access, name), errors);
                    walk(fields, inner, (&at, &p), (access, name), refs, errors);
                }
            }
            (FieldKind::RichText { .. }, v @ Value::String(_)) => {
                let src = v.as_str().unwrap_or_default();
                markdown(&at, &f.kind, src, None, refs, errors);
                *v = as_markdown(src);
            }
            (
                FieldKind::Relationship {
                    relation_to,
                    has_many,
                    ..
                }
                | FieldKind::Upload {
                    relation_to,
                    has_many,
                    ..
                },
                v,
            ) => {
                let upload = matches!(f.kind, FieldKind::Upload { .. });
                let mut one = |v: &mut Value, at: String| match upload {
                    true => media(v, &at, relation_to, errors),
                    false => link(v, at, relation_to, refs, errors),
                };
                match v {
                    Value::Array(items) if *has_many => {
                        for (i, item) in items.iter_mut().enumerate() {
                            one(item, format!("{at}.{i}"));
                        }
                    }
                    v => one(v, at),
                }
            }
            _ => {}
        }
    }
}

/// Refuses each key of `obj`, a group or row inside the document at `(prefix, path)`, the
/// schema doesn't name or the key can't read, as `read_document` does at the top level.
/// `own` are the keys a row has besides its fields.
fn unread(
    fields: &[Field],
    obj: &Map<String, Value>,
    (prefix, path): (&str, &str),
    own: &[&str],
    (access, name): (&Value, &str),
    errors: &mut Vec<String>,
) {
    let fields = data_fields(fields);
    for k in obj.keys().filter(|k| !own.contains(&k.as_str())) {
        let at = join(prefix, k);
        // `/api/access` lists nested fields by path without row indices (`rows.text`)
        let listed = access.get("fields").map(|a| &a[join(path, k)]);
        match (fields.iter().any(|f| &f.name == k), listed) {
            (true, None) => {}
            (true, Some(a)) if a["read"] == true => {}
            (false, None | Some(Value::Null)) => {
                errors.push(format!("{} isn't a field of {name}", q(&at)))
            }
            _ => errors.push(format!("the key can't read {}", q(&at))),
        }
    }
}

/// `s` as an id: only the hyphenated form a server writes (`0190c5c8-7b5e-…`).
fn uuid(s: &str) -> Option<Uuid> {
    (s.len() == 36).then(|| Uuid::try_parse(s).ok()).flatten()
}

/// A link by id as the API takes it: `{id: <uuid>}` becomes the bare id, and where the
/// field takes several collections `{relationTo, id}` becomes `{relationTo, value}`.
/// `false` when `v` isn't an object with an `id`, which is left for the caller.
fn by_id(v: &mut Value, at: &str, to: &RelationTo, errors: &mut Vec<String>) -> bool {
    let Value::Object(o) = v else { return false };
    let Some(raw) = o.get("id") else { return false };
    let Some(id) = raw.as_str().and_then(uuid) else {
        errors.push(format!("{at}: `id` isn't a UUID"));
        return true;
    };
    let id = id.to_string();
    match (to, o.get("relationTo")) {
        (RelationTo::One(_), None) if o.len() == 1 => *v = id.into(),
        (RelationTo::One(t), Some(c)) if o.len() == 2 => match c.as_str() == Some(t.as_str()) {
            true => *v = id.into(),
            false => errors.push(format!(
                "{at}: this field links only to {t}; drop relationTo"
            )),
        },
        (RelationTo::Many(_), Some(Value::String(c))) if o.len() == 2 && to.allows(c) => {
            *v = json!({"relationTo": c, "value": id})
        }
        (RelationTo::Many(_), Some(c)) if o.len() == 2 => errors.push(format!(
            "{at}: {}: it links to {to}",
            q(&c.as_str().map_or_else(|| c.to_string(), str::to_owned))
        )),
        (RelationTo::Many(_), None) => errors.push(format!(
            "{at}: `{{id}}` names no collection; write {{relationTo, value}}"
        )),
        (RelationTo::One(_), _) => errors.push(format!("{at}: a link by id is {{id: <uuid>}}")),
        (RelationTo::Many(_), _) => {
            errors.push(format!("{at}: a link by id is {{relationTo, id: <uuid>}}"))
        }
    }
    true
}

/// A relationship value: a slug (`ann`, `authors/ann`) becomes a `SlugRef`; an id, as a
/// string or `{id: …}`, is put the way the API takes it.
fn link(
    v: &mut Value,
    at: String,
    to: &RelationTo,
    refs: &mut Vec<SlugRef>,
    errors: &mut Vec<String>,
) {
    if by_id(v, &at, to, errors) {
        return;
    }
    let Value::String(s) = v else { return };
    // shortcut: a slug spelled as a hyphenated UUID reads as an id, since a .json pull
    // writes links as bare ids; such a slug can't be linked by name, only by {id}
    if uuid(s).is_some() {
        return;
    }
    let (collection, slug) = match (s.split_once('/'), to) {
        (Some((c, slug)), _) => (c, slug),
        (None, RelationTo::One(c)) => (c.as_str(), s.as_str()),
        (None, RelationTo::Many(cs)) => {
            let ways: Vec<String> = cs.iter().map(|c| format!("{c}/{s}")).collect();
            return errors.push(format!(
                "{at}: {} names no collection; write {}",
                q(s),
                ways.join(" or ")
            ));
        }
    };
    if !to.allows(collection) {
        return errors.push(format!("{at}: {}: it links to {to}", q(s)));
    }
    if !is_slug(slug) {
        return errors.push(format!("{at}: {} isn't a slug", q(slug)));
    }
    let (collection, slug) = (collection.to_owned(), slug.to_owned());
    let at = match to.is_polymorphic() {
        true => {
            *v = json!({"relationTo": collection, "value": slug});
            format!("{at}.value")
        }
        false => {
            *v = Value::String(slug.clone());
            at
        }
    };
    refs.push(SlugRef {
        at,
        collection,
        slug,
        line: None,
        rich: false,
    });
}

/// An upload value: `media:<id>` or `media:<collection>/<id>` becomes the id (a link, where
/// the field takes several collections); an id, as a string or `{id: …}`, is put the way
/// the API takes it.
fn media(v: &mut Value, at: &str, to: &RelationTo, errors: &mut Vec<String>) {
    if by_id(v, at, to, errors) {
        return;
    }
    let Value::String(s) = v else { return };
    if uuid(s).is_some() {
        return;
    }
    let Some(rest) = s.strip_prefix("media:") else {
        return errors.push(if richtext::is_url(s) || s.starts_with('/') {
            format!(
                "{at}: {} isn't an upload: write media:<id>, {{id: …}} or a path beside this file",
                q(s)
            )
        } else {
            format!("{at}: {LOCAL_FILES}")
        });
    };
    let (collection, id) = match rest.split_once('/') {
        Some((c, id)) => (Some(c), id),
        None => (None, rest),
    };
    let Some(id) = uuid(id) else {
        return errors.push(format!(
            "{at}: {} isn't media:<id> or media:<collection>/<id>",
            q(s)
        ));
    };
    let collection = match (collection, to) {
        (Some(c), _) if !to.allows(c) => {
            return errors.push(format!("{at}: {}: it takes uploads from {to}", q(s)));
        }
        (Some(c), _) => c.to_owned(),
        (None, RelationTo::One(c)) => c.clone(),
        (None, RelationTo::Many(_)) => {
            return errors.push(format!(
                "{at}: {} names no collection; write media:<collection>/<id>",
                q(s)
            ));
        }
    };
    *v = match to.is_polymorphic() {
        true => json!({"relationTo": collection, "value": id.to_string()}),
        false => id.to_string().into(),
    };
}

/// Which server document a file is (spec D5).
#[derive(Debug)]
pub enum Matched {
    Existing {
        id: Uuid,
        /// As read: `depth=0`, the draft where the key reads drafts.
        stored: Map<String, Value>,
        #[allow(dead_code)] // --publish sends it as its precondition (step 7)
        updated_at: String,
        #[allow(dead_code)] // --publish skips a scheduled document (step 7)
        status: String,
        /// What to say about the match, like "matched by slug; its id here is …".
        said: Option<String>,
    },
    Create {
        /// Send the file's `id`: the server takes ids on create.
        send_id: bool,
        said: Option<String>,
    },
    Failed(String),
}

/// The longest URL a slug lookup sends (spec M8).
const MAX_URL: usize = 4096;
/// The most values the server takes in one `[in]`, and the most documents in a page.
const MAX_IN: usize = 100;

/// The most pages one list lookup follows.
const MAX_PAGES: usize = 100;

/// Why a lookup gave no answer: the file's problem, or the run's (spec D15).
enum Why {
    File(String),
    /// The server is unreachable, the path was refused, or the key was: exit 2.
    Stop(Fatal),
}

impl From<String> for Why {
    fn from(s: String) -> Self {
        Why::File(s)
    }
}

impl From<&str> for Why {
    fn from(s: &str) -> Self {
        Why::File(s.into())
    }
}

/// Matches each file to a server document, in D5's one order: its `id`, then its slug, else
/// a create. Only reads: every file that can't be matched safely fails before any write.
/// An unreachable server, a refused path or a refused key stops the run (spec D15).
pub async fn match_all(
    client: &Client,
    site: &Site,
    inputs: &[Input],
) -> Result<Vec<Matched>, Fatal> {
    let mut out = Vec::with_capacity(inputs.len());
    // shortcut: one file at a time; run them concurrently if big pushes are slow
    for input in inputs {
        out.push(match match_one(client, site, input).await {
            Ok(m) => m,
            Err(Why::File(why)) => Matched::Failed(why),
            Err(Why::Stop(f)) => return Err(f),
        });
    }
    // A slug that a file matched by id renames its document away from is free: another
    // file whose slug found that document is a new one, made after the rename.
    let freed: HashMap<Key, Uuid> = inputs
        .iter()
        .zip(&out)
        .filter_map(|(i, m)| match m {
            Matched::Existing { id, stored, .. } if i.id == Some(*id) => {
                let field = site.collections.get(&i.collection)?.schema.slug_field()?;
                let was = stored.get(&field.name)?.as_str()?;
                (Some(was) != i.slug.as_deref()).then(|| ((i.collection.clone(), was.into()), *id))
            }
            _ => None,
        })
        .collect();
    for (input, m) in inputs.iter().zip(out.iter_mut()) {
        let c = &input.collection;
        if let Matched::Existing { id, .. } = m
            && input.id != Some(*id)
            && let Some(slug) = &input.slug
            && freed.get(&(c.clone(), slug.clone())) == Some(id)
        {
            *m = create(site, input);
        }
        // A draft the key can't read, the next push can't find, and would create again.
        let blind = (site.collections.get(c)).is_some_and(|r| r.schema.drafts() && !r.drafts);
        if blind && matches!(m, Matched::Create { .. }) {
            *m = Matched::Failed(format!(
                "this key can't read the drafts it would create in {c}; it needs read:drafts"
            ));
        }
    }
    // Two files naming one document, or giving two documents one slug, by any step, both
    // fail (spec D5).
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut twin: Vec<Option<usize>> = vec![None; inputs.len()];
    for (n, (input, m)) in inputs.iter().zip(&out).enumerate() {
        let c = &input.collection;
        let slug = input.slug.as_ref().map(|s| format!("{c}:{s}"));
        let keys: Vec<String> = match m {
            Matched::Existing { .. } if c == "globals" => slug.into_iter().collect(),
            Matched::Existing { id, .. } => [format!("{c}/{id}")].into_iter().chain(slug).collect(),
            Matched::Create { .. } => (input.id.map(|id| format!("{c}/{id}")).into_iter())
                .chain(slug)
                .collect(),
            Matched::Failed(_) => vec![],
        };
        for k in keys {
            match seen.get(&k) {
                Some(&first) => {
                    twin[n] = Some(first);
                    twin[first].get_or_insert(n);
                }
                None => {
                    seen.insert(k, n);
                }
            }
        }
    }
    for (n, other) in twin.into_iter().enumerate() {
        if let Some(o) = other {
            let file = inputs[o].file.to_string_lossy();
            out[n] = Matched::Failed(format!("{} names the same document", q(&file)));
        }
    }
    Ok(out)
}

async fn match_one(client: &Client, site: &Site, input: &Input) -> Result<Matched, Why> {
    let c = input.collection.as_str();
    if c == "globals" {
        let name = input.slug.as_deref().unwrap_or_default();
        let r = site
            .globals
            .get(name)
            .ok_or("not a global the key can read")?;
        let path = format!("api/globals/{}?depth=0{}", seg(name)?, draft_param(r));
        let doc = find(client, &path).await?.ok_or("the global isn't there")?;
        return existing(doc, None);
    }
    let r = (site.collections.get(c))
        .ok_or_else(|| format!("{} isn't a collection you can read", q(c)))?;
    let base = format!("api/{}", seg(c)?);

    if let Some(id) = input.id {
        let one = format!("{base}/{id}?depth=0");
        let mut doc = find(client, &format!("{one}{}", draft_param(r))).await?;
        // `readDrafts: conditional` hides some drafts outright; the published copy is still
        // this document, and creating it again would be a second copy.
        if doc.is_none() && r.drafts {
            doc = find(client, &one).await?;
        }
        if let Some(doc) = doc {
            return existing(doc, None);
        }
    }

    if r.schema.upload.is_some() {
        return Err(format!("{c} holds uploads, which push matches in a later release").into());
    }
    let Some(field) = r.schema.slug_field() else {
        return match (input.id, site.allow_id_on_create) {
            (Some(_), true) => Ok(Matched::Create {
                send_id: true,
                said: None,
            }),
            (Some(_), false) => Err(format!(
                "this server doesn't take ids on create and {c} has no slug field; turn on allow_id_on_create, or add a slug field"
            ).into()),
            (None, _) => Err(format!("add a slug field to {c}, or an `id`").into()),
        };
    };
    // read_document always names a document in a slug collection
    let slug = input.slug.as_deref().ok_or("the file names no slug")?;
    let list = format!(
        "{base}?where[{}][equals]={}&depth=0&limit=2",
        field.name,
        encode(slug)
    );
    // Two hits already decide, so one page of two is enough.
    match page(client, &format!("{list}{}", draft_param(r)))
        .await?
        .0
        .as_slice()
    {
        [doc] => {
            let found = doc["id"].as_str().unwrap_or_default();
            let said = input
                .id
                .map(|_| format!("matched by slug; its id here is {found}"));
            return existing(doc.clone(), said);
        }
        [a, b, ..] => {
            return Err(format!(
                "two documents here have the slug {slug}: {} and {}; push with `id:` to pick one",
                a["id"].as_str().unwrap_or_default(),
                b["id"].as_str().unwrap_or_default()
            )
            .into());
        }
        [] => {}
    }
    // No draft has it: a published copy that does is a document whose draft was renamed.
    if r.drafts
        && let [doc, ..] = page(client, &list).await?.0.as_slice()
    {
        let id = doc["id"].as_str().unwrap_or_default();
        let draft = find(client, &format!("{base}/{}?depth=0&draft=true", seg(id)?)).await?;
        let now = match draft.as_ref().and_then(|d| d[&field.name].as_str()) {
            Some(s) => format!("is now {s}"),
            None => "is hidden from this key".into(),
        };
        return Err(format!(
            "published as {slug} on {id}, whose draft {now}; push with `id:` to pick it"
        )
        .into());
    }
    Ok(create(site, input))
}

/// A create of `input`'s document, with its `id` where the server takes ids.
fn create(site: &Site, input: &Input) -> Matched {
    let off = input.id.is_some() && !site.allow_id_on_create;
    Matched::Create {
        send_id: input.id.is_some() && site.allow_id_on_create,
        said: off.then(|| "this server doesn't take ids on create".into()),
    }
}

fn existing(doc: Value, said: Option<String>) -> Result<Matched, Why> {
    let Value::Object(stored) = doc else {
        return Err("the server answered without a document".into());
    };
    let text = |k: &str| {
        stored
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    // a global never saved has no id yet
    let id = Uuid::try_parse(&text("id")).unwrap_or_default();
    Ok(Matched::Existing {
        id,
        updated_at: text("updatedAt"),
        status: text("status"),
        stored,
        said,
    })
}

fn seg(s: &str) -> Result<&str, String> {
    client::segment(s).map_err(|Fatal(why)| why)
}

fn encode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// GETs `path`: the answer, or `None` on a 404.
async fn find(client: &Client, path: &str) -> Result<Option<Value>, Why> {
    match client.get_json(path).await {
        Ok(v) => Ok(Some(v)),
        Err(Failure::Status { status: 404, .. }) => Ok(None),
        Err(e) => Err(failed(client, "GET", path, e)),
    }
}

/// GETs the list at `path`: its `docs`, every page of them, up to `MAX_PAGES`.
async fn docs(client: &Client, path: &str) -> Result<Vec<Value>, Why> {
    let mut out = Vec::new();
    for n in 1..=MAX_PAGES {
        let (found, more) = page(client, &format!("{path}&page={n}")).await?;
        let last = found.is_empty() || !more;
        out.extend(found);
        if last {
            return Ok(out);
        }
    }
    Err(format!("GET /{} answered more than {MAX_PAGES} pages", route(path)).into())
}

/// GETs one page of the list at `at`: its `docs`, and whether there's a next page.
async fn page(client: &Client, at: &str) -> Result<(Vec<Value>, bool), Why> {
    let mut v = (client.get_json(at).await).map_err(|e| failed(client, "GET", at, e))?;
    let Value::Array(found) = v["docs"].take() else {
        return Err(format!("GET /{} answered without docs", route(at)).into());
    };
    Ok((found, v["hasNextPage"] == true))
}

/// `path` without its query.
fn route(path: &str) -> &str {
    path.split('?').next().unwrap_or_default()
}

/// A failed request: the run's when the server can't be reached or refused the key, else
/// the file's, with the server's words escaped, since they're untrusted.
fn failed(client: &Client, method: &str, path: &str, e: Failure) -> Why {
    match e {
        Failure::Stopped(f) => Why::Stop(f),
        Failure::Status { status: 401, .. } => Why::Stop(Fatal(format!(
            "{} refused the key (401); check TACHYON_API_KEY",
            client.base.as_str().trim_end_matches('/')
        ))),
        Failure::Status { status, body } => {
            let why = body["detail"]
                .as_str()
                .or(body["title"].as_str())
                .or(body.as_str());
            Why::File(format!(
                "{method} /{} answered {status}{}",
                route(path),
                why.map(|w| format!(": {w}")).unwrap_or_default()
            ))
        }
    }
}

/// Collection and slug to id: what `resolve_refs` found, and each file's failure.
pub type Resolved = (Vec<Option<String>>, HashMap<(String, String), String>);

/// Puts each front matter `SlugRef`'s id in its place, and checks every one, rich text's
/// too, is a document here or one this run creates or renames to (`created`, as collection
/// and slug). Slugs in `fresh`, which this run creates, are never looked up: a document
/// found holding one is being renamed away from it. Returns each file's failure, and
/// every slug found as collection and slug to id.
/// Lookups are `[in]` lists, as many slugs a request as fit in 4 KB of URL (spec M8).
/// An unreachable server, a refused path or a refused key stops the run (spec D15).
pub async fn resolve_refs(
    client: &Client,
    site: &Site,
    inputs: &mut [Input],
    created: &HashSet<Key>,
    fresh: &HashSet<Key>,
) -> Result<Resolved, Fatal> {
    let mut wanted: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for r in inputs.iter().flat_map(|i| &i.refs) {
        if !fresh.contains(&(r.collection.clone(), r.slug.clone())) {
            wanted.entry(&r.collection).or_default().insert(&r.slug);
        }
    }
    // collection and slug to every id it names; or why the collection couldn't be read
    let mut found: HashMap<(String, String), BTreeSet<String>> = HashMap::new();
    let mut too_long: HashSet<(String, String)> = HashSet::new();
    let mut broken: HashMap<String, String> = HashMap::new();
    for (c, slugs) in wanted {
        // A collection the key can't read has no documents it can link.
        let Some(r) = site.collections.get(c) else {
            continue;
        };
        match lookup(client, c, r, slugs).await {
            Ok((ids, long)) => {
                for (slug, id) in ids {
                    found.entry((c.to_owned(), slug)).or_default().insert(id);
                }
                too_long.extend(long.into_iter().map(|s| (c.to_owned(), s)));
            }
            Err(Why::File(why)) => {
                broken.insert(c.to_owned(), why);
            }
            Err(Why::Stop(f)) => return Err(f),
        }
    }

    let mut failures = Vec::with_capacity(inputs.len());
    for input in inputs.iter_mut() {
        let Input { refs, fields, .. } = input;
        let mut why = Vec::new();
        for r in refs.iter() {
            let place = match r.line {
                Some(l) => format!("{}: line {l}", r.at),
                None => r.at.clone(),
            };
            let named = q(&format!("{}/{}", r.collection, r.slug));
            let key = (r.collection.clone(), r.slug.clone());
            match (broken.get(&r.collection), found.get(&key)) {
                (Some(e), _) => why.push(format!("{place}: {e}")),
                (_, Some(ids)) if ids.len() > 1 => {
                    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
                    why.push(format!(
                        "{place}: {named} names {} documents here ({}); link by {{id}}",
                        ids.len(),
                        ids.join(", ")
                    ))
                }
                (_, Some(ids)) => {
                    if !r.rich
                        && let Some(v) = value_at(fields, &r.at)
                    {
                        *v = ids.first().cloned().unwrap_or_default().into();
                    }
                }
                _ if created.contains(&key) => {}
                // judged against the first pass's room
                _ if too_long.contains(&key) => why.push(format!(
                    "{place}: {named} is too long to look up on this server; link by {{id}}"
                )),
                _ => why.push(format!("{place}: {named} isn't a document you can read")),
            }
        }
        failures.push((!why.is_empty()).then(|| why.join("; ")));
    }
    let ids = found
        .into_iter()
        .filter(|(_, ids)| ids.len() == 1)
        .filter_map(|(k, ids)| Some((k, ids.into_iter().next()?)))
        .collect();
    Ok((failures, ids))
}

/// The value at `at` (`author`, `related.1`, `editor.value`) in `fields`.
fn value_at<'a>(fields: &'a mut Map<String, Value>, at: &str) -> Option<&'a mut Value> {
    let (head, rest) = at.split_once('.').unwrap_or((at, ""));
    let v = fields.get_mut(head)?;
    match rest {
        "" => Some(v),
        // field names hold no `.`, `/` or `~` (they start with a letter, then letters, digits, _)
        rest => v.pointer_mut(&format!("/{}", rest.replace('.', "/"))),
    }
}

/// Slug and id of each of `slugs` found in `c`, drafts first where the key reads them, then
/// published copies for the rest, since `readDrafts: conditional` hides some drafts
/// outright; and the slugs too long to fit in a lookup's URL at all.
async fn lookup(
    client: &Client,
    c: &str,
    r: &Remote,
    slugs: BTreeSet<&str>,
) -> Result<(Vec<(String, String)>, Vec<String>), Why> {
    let Some(field) = r.schema.slug_field() else {
        return Err(format!("{c} has no slug field; link to it by {{id}}").into());
    };
    let mut out = Vec::new();
    let mut too_long = Vec::new();
    let mut left: Vec<&str> = slugs.into_iter().collect();
    let passes: &[&str] = if r.drafts {
        &["&draft=true", ""]
    } else {
        &[""]
    };
    for draft in passes {
        let head = format!(
            "api/{}?depth=0&limit={MAX_IN}{draft}&where[{}][in]=",
            seg(c)?,
            field.name
        );
        // Room left for the slugs, with `&page=` and three digits on the end.
        let room = MAX_URL.saturating_sub(client.base.as_str().len() + head.len() + 9);
        let mut batch = String::new();
        let mut count = 0;
        let mut batches = Vec::new();
        for s in &left {
            let e = encode(s);
            if e.len() > room {
                too_long.push((*s).to_owned());
                continue;
            }
            if count > 0 && (count == MAX_IN || batch.len() + 1 + e.len() > room) {
                batches.push(std::mem::take(&mut batch));
                count = 0;
            }
            if count > 0 {
                batch.push(',');
            }
            batch.push_str(&e);
            count += 1;
        }
        if count > 0 {
            batches.push(batch);
        }
        for b in batches {
            for doc in docs(client, &format!("{head}{b}")).await? {
                if let (Some(slug), Some(id)) = (doc[&field.name].as_str(), doc["id"].as_str()) {
                    out.push((slug.to_owned(), id.to_owned()));
                }
            }
        }
        left.retain(|s| !out.iter().any(|(f, _)| f == s) && !too_long.iter().any(|t| t == s));
    }
    Ok((out, too_long))
}

/// The top-level names of the fields `input` sets whose value differs from `stored`, the
/// copy a write would replace (spec D6). It's compared as the server would store it:
/// Markdown converted, each slug link named by `id_of(collection, slug)`, row and block
/// node ids adopted by position where the file has none (D6a), groups merged and defaults
/// filled. Then dates compare as instants, numbers by value, and rich text from Markdown
/// in `markdown_normal` form. What the schema doesn't name inside a field (a field the key
/// can't read, or a computed one) is passed over, since it can't be read back. Anything
/// in doubt differs: `skipUnchanged` makes a needless write a no-op on the server, while
/// a false "equal" would lose an edit.
pub fn differing(
    schema: &tachyon_core::CollectionSchema,
    stored: &Map<String, Value>,
    input: &Map<String, Value>,
    id_of: &dyn Fn(&str, &str) -> Option<String>,
) -> Vec<String> {
    let fields = schema.data();
    let mut sent = input.clone();
    // paths of the rich text read from Markdown; top-level names of what didn't read
    let (mut markdown, mut unsure) = (HashSet::new(), HashSet::new());
    tachyon_core::rich_texts_mut(fields, &mut sent, &mut |path, kind, v| {
        if v.get("format").is_none_or(|f| f != "markdown") {
            return;
        }
        match v["value"]
            .as_str()
            .and_then(|s| local_markdown(s, kind, id_of))
        {
            Some(doc) => {
                *v = doc;
                markdown.insert(path.to_owned());
            }
            None => {
                unsure.insert(path.split('.').next().unwrap_or(path).to_owned());
            }
        }
    });
    tachyon_core::adopt_ids(fields, &mut sent, stored);
    let after = tachyon_core::merged(fields, &Value::Object(sent), Some(stored));
    input
        .keys()
        .filter(|k| {
            unsure.contains(*k)
                || fields.iter().find(|f| &f.name == *k).is_none_or(|f| {
                    !f.computed && !same(&f.kind, stored.get(*k), after.get(*k), k, &markdown)
                })
        })
        .cloned()
        .collect()
}

/// `src`, Markdown for rich text of `kind`, as the server reads it, each slug link named
/// by `id_of`; `None` when it doesn't read or a slug isn't named.
fn local_markdown(
    src: &str,
    kind: &FieldKind,
    id_of: &dyn Fn(&str, &str) -> Option<String>,
) -> Option<Value> {
    let mut doc = richtext::from_markdown(src, kind).ok()?;
    let mut named = true;
    richtext::slug_refs_mut(&mut doc, kind, &mut |_, link| {
        let text = |k: &str| link.get(k).and_then(Value::as_str).unwrap_or_default();
        let id = id_of(text("relationTo"), text("slug"));
        named &= id.is_some();
        link.remove("line");
        link.remove("slug");
        link.insert("value".into(), id.map_or(Value::Null, Value::String));
    });
    named.then_some(doc)
}

/// Whether `old`, stored, and `new`, as the write would store it, hold the same value of a
/// field of `kind` at `path`. Absent is null.
fn same(
    kind: &FieldKind,
    old: Option<&Value>,
    new: Option<&Value>,
    path: &str,
    markdown: &HashSet<String>,
) -> bool {
    let (old, new) = (old.unwrap_or(&Value::Null), new.unwrap_or(&Value::Null));
    match (kind, old, new) {
        (FieldKind::Group { fields }, _, Value::Object(_)) => {
            same_fields(fields, old, new, path, markdown)
        }
        (FieldKind::Array { .. } | FieldKind::Blocks { .. }, Value::Array(o), Value::Array(n)) => {
            o.len() == n.len()
                && o.iter().zip(n).enumerate().all(|(i, (o, n))| {
                    // An array row's `id` is a field the schema names, if any (D6a): this
                    // server stores array rows without ids, so a change only to a row's
                    // id isn't compared.
                    let (fields, own) = match kind {
                        FieldKind::Array { fields, .. } => (fields.as_slice(), &[][..]),
                        _ => (
                            n.get("blockType")
                                .and_then(Value::as_str)
                                .and_then(|b| kind.block(b))
                                .map_or(&[][..], |b| b.fields.as_slice()),
                            tachyon_core::schema::BLOCK_ROW_KEYS,
                        ),
                    };
                    let null = &Value::Null;
                    o.is_object()
                        && n.is_object()
                        && own.iter().all(|k| {
                            publish::same(o.get(*k).unwrap_or(null), n.get(*k).unwrap_or(null))
                        })
                        && same_fields(fields, o, n, &format!("{path}.{i}"), markdown)
                })
        }
        (FieldKind::RichText { .. }, _, _) if markdown.contains(path) => publish::same(
            &richtext::markdown_normal(old, &NORMAL),
            &richtext::markdown_normal(new, &NORMAL),
        ),
        (FieldKind::Date { date_only: false }, Value::String(o), Value::String(n)) => {
            match (normalize_date_time(o), normalize_date_time(n)) {
                (Some(o), Some(n)) => o == n,
                _ => o == n,
            }
        }
        _ => publish::same(old, new),
    }
}

/// `same` for each field of `fields` the schema shows, in objects `old` and `new`.
fn same_fields(
    fields: &[Field],
    old: &Value,
    new: &Value,
    path: &str,
    markdown: &HashSet<String>,
) -> bool {
    let at = |v: &Value, k: &str| v.as_object().and_then(|o| o.get(k)).cloned();
    data_fields(fields).iter().filter(|f| !f.computed).all(|f| {
        let (o, n) = (at(old, &f.name), at(new, &f.name));
        same(
            &f.kind,
            o.as_ref(),
            n.as_ref(),
            &join(path, &f.name),
            markdown,
        )
    })
}

/// How rich text renders for the compare: nothing populated is at hand (`depth=0`), so
/// links show as their text and an upload as `<collection>/<id>`, which never reads the
/// same for a different file.
const NORMAL: richtext::RenderCtx<'static> = richtext::RenderCtx {
    link_url: &no_answer,
    title: &no_answer,
    slug: &no_answer,
    upload: &upload_by_id,
};

fn no_answer(_: &str, _: &Value) -> Option<String> {
    None
}

fn upload_by_id(to: &str, id: &Value) -> Option<richtext::UploadView> {
    Some(richtext::UploadView {
        url: String::new(),
        width: None,
        height: None,
        alt: None,
        mime_type: String::new(),
        filename: format!("{to}/{}", id.as_str()?),
        srcset: Vec::new(),
        sources: Vec::new(),
    })
}

/// JSON whose objects may not repeat a key, at any depth: serde_json keeps the last one,
/// and a reviewer reads the first (spec D4 refuses them in YAML for the same reason).
struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(StrictVisitor).map(Strict)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("JSON")
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_bool<E>(self, b: bool) -> Result<Value, E> {
        Ok(b.into())
    }
    fn visit_i64<E>(self, n: i64) -> Result<Value, E> {
        Ok(n.into())
    }
    fn visit_u64<E>(self, n: u64) -> Result<Value, E> {
        Ok(n.into())
    }
    fn visit_f64<E>(self, n: f64) -> Result<Value, E> {
        Ok(serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number))
    }
    fn visit_str<E>(self, s: &str) -> Result<Value, E> {
        Ok(s.into())
    }
    fn visit_string<E>(self, s: String) -> Result<Value, E> {
        Ok(s.into())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut out = Vec::new();
        while let Some(Strict(v)) = seq.next_element()? {
            out.push(v);
        }
        Ok(out.into())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut out = Map::new();
        while let Some(k) = map.next_key::<String>()? {
            if out.contains_key(&k) {
                return Err(de::Error::custom(format!("{} is in the file twice", q(&k))));
            }
            let Strict(v) = map.next_value()?;
            out.insert(k, v);
        }
        Ok(out.into())
    }
}

/// Reads `src`, the Markdown of the rich text field at `at`, as the server would, so its
/// errors come before any request. `first` is the line of the file it starts on (the
/// body's); without it (a front matter value) lines are counted within the value. Its
/// links by slug become `SlugRef`s; the value itself stays Markdown.
fn markdown(
    at: &str,
    kind: &FieldKind,
    src: &str,
    first: Option<usize>,
    refs: &mut Vec<SlugRef>,
    errors: &mut Vec<String>,
) {
    match richtext::from_markdown(src, kind) {
        Ok(mut doc) => richtext::slug_refs_mut(&mut doc, kind, &mut |_, r| {
            refs.push(SlugRef {
                at: at.into(),
                collection: r["relationTo"].as_str().unwrap_or_default().into(),
                slug: r["slug"].as_str().unwrap_or_default().into(),
                line: first
                    .zip(r["line"].as_u64())
                    .map(|(f, l)| f + l as usize - 1),
                rich: true,
            })
        }),
        Err(found) => errors.extend(found.into_iter().map(|e| {
            let lined = e
                .message
                .strip_prefix("line ")
                .and_then(|rest| rest.split_once(": "))
                .and_then(|(n, m)| Some((n.parse::<usize>().ok()?, m)));
            match (lined, first) {
                (Some((n, m)), Some(f)) => format!("{at}: line {}: {m}", f + n - 1),
                (Some((n, m)), None) => format!("{at}: line {n} of its value: {m}"),
                (None, _) => format!("{at}: {}", e.message),
            }
        })),
    }
}

/// What a `.json` file's `_published` gets until `--publish` reads it.
const PUBLISHED: &str = "`_published` is read in a later release; push writes drafts";

/// A 409 on a create with the file's id, where nothing else can find the document.
const TAKEN: &str =
    "that id is taken here (in use, trashed or deleted); give the file a new id or remove it";

/// Said with a failed write that broke a link cycle (spec D6).
const CYCLE: &str = "these files link to each other; push one without the link first";

/// At most this many of one 422's errors are printed (spec D15).
const MAX_ERRORS: usize = 20;

/// What a push prints and counts (spec D15). Every line goes through [`shown`].
#[derive(Default)]
struct Out {
    created: usize,
    updated: usize,
    unchanged: usize,
    failed: usize,
}

impl Out {
    /// A document line (`+ ~ =`), on stdout.
    fn line(&self, s: &str) {
        println!("{}", shown(s));
    }

    /// A `!` note, on stderr.
    fn note(&self, s: &str) {
        eprintln!("{}", shown(s));
    }

    /// `file` failed, for each of `why` (at most `MAX_ERRORS` of them).
    fn fail(&mut self, file: &str, why: &[String]) {
        for w in why.iter().take(MAX_ERRORS) {
            eprintln!("{}", shown(&format!("✗ {file}: {w}")));
        }
        if why.len() > MAX_ERRORS {
            let more = why.len() - MAX_ERRORS;
            eprintln!("{}", shown(&format!("✗ {file}: and {more} more")));
        }
        self.failed += 1;
    }
}

/// One write still to do: a file's document, or the links a cycle left out of its create.
enum Job {
    Doc(Matched),
    /// PATCH these fields of the document with this id, made without them; then say
    /// `said` with its `+ create` line, or, for an update, its `~ update` line of `diff`.
    Links {
        id: String,
        fields: Vec<String>,
        said: Option<String>,
        diff: Option<Vec<String>>,
    },
}

/// Collection and slug: how files link documents.
type Key = (String, String);

/// Pushes what `walked` found under `dir`: reads each file, matches it, resolves its links,
/// compares it, then writes in rounds (spec D5, D6): each round writes every file whose
/// links all exist by then, updates first (renames before the rest), then creates. A cycle
/// among new documents is made without its links, which are PATCHed after. `dry_run` sends
/// no write and prints the same lines.
pub async fn run(
    client: &Client,
    site: &Site,
    dir: &Path,
    walked: Walk,
    dry_run: bool,
) -> Result<Exit, Fatal> {
    let mut out = Out::default();
    if dry_run && walked.hidden > 0 {
        let n = walked.hidden;
        let s = if n == 1 { "" } else { "s" };
        out.note(&format!(
            "! {n} hidden name{s} skipped (dot-files, _-names, node_modules)"
        ));
    }
    let mut inputs = Vec::new();
    let mut users = false;
    for entry in walked.entries {
        match entry {
            Entry::Skipped { path, why } => {
                out.note(&format!("! {}: skipped; {why}", path.display()))
            }
            Entry::Upload { file, .. } => out.note(&format!(
                "! {}: skipped; uploads are pushed in a later release",
                file.display()
            )),
            // One line for the folder, however many files it holds (spec D3). Skipped, not
            // failed: a repo holding a users/ folder would otherwise fail every push.
            Entry::Document { collection, .. } if collection == "users" => {
                if !std::mem::replace(&mut users, true) {
                    out.note(&format!("! users: skipped; {NO_USERS}"));
                }
            }
            Entry::Document { collection, path } => {
                let file = path.to_string_lossy().into_owned();
                let src = match files::read_text(dir, &path) {
                    Ok(src) => src,
                    // It names the file already.
                    Err(e) => {
                        eprintln!("{}", shown(&format!("✗ {e}")));
                        out.failed += 1;
                        continue;
                    }
                };
                match read_document(site, &collection, &path, &src) {
                    Ok(input) if input.published.is_some() => out.fail(&file, &[PUBLISHED.into()]),
                    Ok(input) => inputs.push(input),
                    Err(errors) => out.fail(&file, &errors),
                }
            }
        }
    }

    let matched = match_all(client, site, &inputs).await?;
    let key = |i: &Input| {
        (i.collection != "globals")
            .then(|| i.slug.clone().map(|s| (i.collection.clone(), s)))
            .flatten()
    };
    // Links to what this run creates or renames are let through the lookup.
    let known: HashSet<Key> = inputs
        .iter()
        .zip(&matched)
        .filter(|(_, m)| !matches!(m, Matched::Failed(_)))
        .filter_map(|(i, _)| key(i))
        .collect();
    let fresh: HashSet<Key> = inputs
        .iter()
        .zip(&matched)
        .filter(|(_, m)| matches!(m, Matched::Create { .. }))
        .filter_map(|(i, _)| key(i))
        .collect();
    let (failures, mut ids) = resolve_refs(client, site, &mut inputs, &known, &fresh).await?;

    let mut jobs: Vec<(usize, Job)> = Vec::new();
    let mut creating: HashSet<Key> = HashSet::new();
    // The new slugs renames here give: rich text linking one waits for its rename.
    let mut renaming: HashSet<Key> = HashSet::new();
    // Slugs a rename here takes from another document: why a link by one fails.
    let mut twice: HashMap<Key, String> = HashMap::new();
    for (n, (m, failure)) in matched.into_iter().zip(failures).enumerate() {
        let file = inputs[n].file.to_string_lossy().into_owned();
        match (m, failure) {
            (Matched::Failed(why), _) | (_, Some(why)) => out.fail(&file, &[why]),
            (m, None) => {
                match (&m, key(&inputs[n])) {
                    (Matched::Create { .. }, Some(k)) => {
                        creating.insert(k);
                    }
                    // A renamed document is linked by its new slug, unless another
                    // document here still holds it: then a link by it could mean either.
                    (Matched::Existing { id, stored, .. }, Some(k)) => {
                        if renames(site, &inputs[n], stored) {
                            renaming.insert(k.clone());
                        }
                        let id = id.to_string();
                        match ids.get(&k) {
                            Some(other) if *other != id => {
                                let why = format!(
                                    "{} names two documents: {other} here, and {id}, which {file} renames to it",
                                    q(&format!("{}/{}", k.0, k.1))
                                );
                                twice.insert(k, why);
                            }
                            _ => {
                                ids.insert(k, id);
                            }
                        }
                    }
                    _ => {}
                }
                jobs.push((n, Job::Doc(m)));
            }
        }
    }
    // What this run made (with its id, unless a dry run), and what it couldn't.
    let mut done: HashSet<Key> = HashSet::new();
    let mut lost: HashSet<Key> = known
        .iter()
        .filter(|k| !creating.contains(*k) && !ids.contains_key(*k))
        .cloned()
        .collect();

    let mut w = Writer {
        client,
        site,
        dry_run,
        out: &mut out,
        ids: &mut ids,
    };
    while !jobs.is_empty() {
        // A file linking a document that couldn't be made, or by a slug that names two,
        // fails.
        jobs.retain(|(n, job)| {
            let input = &inputs[*n];
            // Made without its links, which wait for this one: the next push adds them.
            let left = match job {
                Job::Links { id, .. } => format!(
                    "; {} is on the server without its links, and the next push adds them",
                    name(input, id)
                ),
                Job::Doc(_) => String::new(),
            };
            let gone: Vec<String> = input
                .refs
                .iter()
                .filter_map(|r| {
                    let k = (r.collection.clone(), r.slug.clone());
                    let named = q(&format!("{}/{}", r.collection, r.slug));
                    match (twice.get(&k), lost.contains(&k)) {
                        (Some(why), _) => Some(format!("{}: {why}", r.at)),
                        (None, true) => Some(format!(
                            "{}: {named} wasn't written: its file failed{left}",
                            r.at
                        )),
                        (None, false) => None,
                    }
                })
                .collect();
            if gone.is_empty() {
                return true;
            }
            w.out.fail(&input.file.to_string_lossy(), &gone);
            if let Some(k) = key(input) {
                lost.insert(k);
            }
            false
        });
        // Front matter has the renamed document's id already; rich text names it by the
        // slug the server looks up as it writes. A file never waits on itself.
        let waits = |n: usize| {
            inputs[n].refs.iter().any(|r| {
                let k = (r.collection.clone(), r.slug.clone());
                let renamed = r.rich && renaming.contains(&k) && key(&inputs[n]) != Some(k.clone());
                (creating.contains(&k) || renamed) && !done.contains(&k)
            })
        };
        let (mut ready, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut jobs)
            .into_iter()
            .partition(|(n, _)| !waits(*n));
        jobs = waiting;
        let mut cycle = false;
        if ready.is_empty() {
            // Every file left waits on a new document that waits too. Those on a cycle are
            // made without their links; a file that only links into one waits for it.
            let creates: HashMap<Key, usize> = jobs
                .iter()
                .filter(|(_, j)| matches!(j, Job::Doc(Matched::Create { .. })))
                .filter_map(|(n, _)| Some((key(&inputs[*n])?, *n)))
                .collect();
            let waits_on = |n: usize| -> Vec<usize> {
                let refs = inputs[n].refs.iter();
                refs.filter_map(|r| creates.get(&(r.collection.clone(), r.slug.clone())))
                    .copied()
                    .collect()
            };
            let on_cycle = |start: usize| {
                let (mut seen, mut stack) = (HashSet::new(), waits_on(start));
                while let Some(n) = stack.pop() {
                    if n == start {
                        return true;
                    }
                    if seen.insert(n) {
                        stack.extend(waits_on(n));
                    }
                }
                false
            };
            let (news, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut jobs)
                .into_iter()
                .partition(|(n, j)| matches!(j, Job::Doc(Matched::Create { .. })) && on_cycle(*n));
            // Renames linking each other's new slugs: written anyway, renames first, and a
            // link the server can't find yet fails its file.
            let (news, rest): (Vec<_>, Vec<_>) = match news.is_empty() {
                true => rest.into_iter().partition(|(n, j)| {
                    matches!(j, Job::Doc(Matched::Existing { .. }))
                        && key(&inputs[*n]).is_some_and(|k| renaming.contains(&k))
                }),
                false => (news, rest),
            };
            if news.is_empty() {
                for (n, _) in rest {
                    let why = "it links a document this run didn't write".to_owned();
                    w.out.fail(&inputs[n].file.to_string_lossy(), &[why]);
                }
                break;
            }
            jobs = rest;
            ready = news;
            cycle = true;
        }
        // Updates first, renames before the rest (so a slug they free is free for a
        // create), then creates, then the links a cycle left out.
        ready.sort_by_key(|(n, j)| match j {
            Job::Doc(Matched::Existing { stored, .. }) => {
                if renames(w.site, &inputs[*n], stored) {
                    0
                } else {
                    1
                }
            }
            Job::Doc(_) => 2,
            Job::Links { .. } => 3,
        });
        for (n, job) in ready {
            let input = &mut inputs[n];
            place(input, w.ids);
            let k = key(input);
            match job {
                Job::Doc(Matched::Existing {
                    id, stored, said, ..
                }) => {
                    // Renames linking each other: rich text naming a new slug not given
                    // yet is written after every rename.
                    let hold: HashSet<&str> = match cycle {
                        true => (input.refs.iter())
                            .filter(|r| {
                                let to = (r.collection.clone(), r.slug.clone());
                                r.rich
                                    && renaming.contains(&to)
                                    && !done.contains(&to)
                                    && k.as_ref() != Some(&to)
                            })
                            .filter_map(|r| r.at.split('.').next())
                            .collect(),
                        false => HashSet::new(),
                    };
                    let made = w.update(input, id, &stored, said, &hold).await?;
                    if let Made::Without { fields, said, .. } = &made {
                        let id = id.to_string();
                        let (fields, diff) = (fields.clone(), said.clone().map(|d| vec![d]));
                        jobs.push((
                            n,
                            Job::Links {
                                id,
                                fields,
                                said: None,
                                diff,
                            },
                        ));
                    }
                    if let Some(k) = k.filter(|k| renaming.contains(k)) {
                        match made {
                            Made::Failed => lost.insert(k),
                            _ => done.insert(k),
                        };
                    }
                }
                Job::Doc(Matched::Create { send_id, said }) => {
                    match w.create(input, send_id, said, cycle && !dry_run).await? {
                        Made::Failed => lost.extend(k),
                        Made::Whole => done.extend(k),
                        Made::Without { id, fields, said } => {
                            done.extend(k);
                            let diff = None;
                            jobs.push((
                                n,
                                Job::Links {
                                    id,
                                    fields,
                                    said,
                                    diff,
                                },
                            ));
                        }
                    }
                }
                Job::Doc(Matched::Failed(_)) => unreachable!("failed matches never wait"),
                Job::Links {
                    id,
                    fields,
                    said,
                    diff,
                } => w.links(input, &id, &fields, said, diff).await?,
            }
        }
    }

    out.line(&format!(
        "pushed {}: {} created, {} updated, {} unchanged, {} failed",
        out.created + out.updated + out.unchanged + out.failed,
        out.created,
        out.updated,
        out.unchanged,
        out.failed
    ));
    Ok(match out.failed {
        0 => Exit::Ok,
        _ => Exit::Failed,
    })
}

/// Puts the id of each document this run made in place of its slug, where the file's
/// front matter links it.
fn place(input: &mut Input, ids: &HashMap<Key, String>) {
    let Input { refs, fields, .. } = input;
    for r in refs.iter().filter(|r| !r.rich) {
        let Some(id) = ids.get(&(r.collection.clone(), r.slug.clone())) else {
            continue;
        };
        if let Some(v) = value_at(fields, &r.at)
            && v.as_str() == Some(r.slug.as_str())
        {
            *v = id.clone().into();
        }
    }
}

/// Whether `input` gives its `stored` document a new slug.
fn renames(site: &Site, input: &Input, stored: &Map<String, Value>) -> bool {
    let r = site.collections.get(&input.collection);
    r.and_then(|r| r.schema.slug_field())
        .is_some_and(|f| stored.get(&f.name).and_then(Value::as_str) != input.slug.as_deref())
}

/// What a create left.
enum Made {
    Failed,
    Whole,
    /// Made without these fields, its links, which wait for the rest of its cycle.
    Without {
        id: String,
        fields: Vec<String>,
        said: Option<String>,
    },
}

/// Writes one file's document at a time, and says so.
struct Writer<'a> {
    client: &'a Client,
    site: &'a Site,
    dry_run: bool,
    out: &'a mut Out,
    ids: &'a mut HashMap<Key, String>,
}

impl Writer<'_> {
    fn remote(&self, input: &Input) -> &Remote {
        let r = match input.collection.as_str() {
            "globals" => self
                .site
                .globals
                .get(input.slug.as_deref().unwrap_or_default()),
            c => self.site.collections.get(c),
        };
        r.expect("read_document names only what the site has")
    }

    /// PATCHes what differs of `stored` (spec D6), or says it's unchanged. Fields in
    /// `hold` that differ are left out, for a later PATCH: `Made::Without` says which, and
    /// as its `said`, every field that differs.
    async fn update(
        &mut self,
        input: &Input,
        id: Uuid,
        stored: &Map<String, Value>,
        said: Option<String>,
        hold: &HashSet<&str>,
    ) -> Result<Made, Fatal> {
        let file = input.file.to_string_lossy();
        let global = input.collection == "globals";
        let name = name(input, &id.to_string());
        if let Some(said) = said {
            self.out.line(&format!("~ {name}: {said}"));
        }
        let r = self.remote(input);
        let ids = &*self.ids;
        let id_of = |c: &str, s: &str| ids.get(&(c.to_owned(), s.to_owned())).cloned();
        let diff = differing(&r.schema, stored, &input.fields, &id_of);
        if diff.is_empty() {
            self.out.line(&format!("= {name}"));
            self.out.unchanged += 1;
            return Ok(Made::Whole);
        }
        let refused = refused(r, &input.fields, &diff, "update");
        if !refused.is_empty() {
            self.out.fail(&file, &refused);
            return Ok(Made::Failed);
        }
        let path = match global {
            // A global never saved has no id: this PATCH makes it.
            true => format!(
                "api/globals/{}?skipUnchanged=true",
                client::segment(&r.schema.slug)?
            ),
            false => format!(
                "api/{}/{id}?skipUnchanged=true",
                client::segment(&input.collection)?
            ),
        };
        let (held, now): (Vec<String>, Vec<String>) = diff
            .iter()
            .cloned()
            .partition(|k| hold.contains(k.as_str()));
        let body = Value::Object(
            now.iter()
                .map(|k| (k.clone(), input.fields[k].clone()))
                .collect(),
        );
        if let Err((_, why)) = self.send(Method::PATCH, &path, &body).await? {
            self.out.fail(&file, &why);
            return Ok(Made::Failed);
        }
        if !held.is_empty() {
            return Ok(Made::Without {
                id: id.to_string(),
                fields: held,
                said: Some(diff.join(", ")),
            });
        }
        if global && id.is_nil() {
            self.out.line(&format!("+ create {name:<28} ({file})"));
            self.out.created += 1;
        } else {
            self.out
                .line(&format!("~ update {name}: {}", diff.join(", ")));
            self.out.updated += 1;
        }
        Ok(Made::Whole)
    }

    /// POSTs the file's document (spec D5 step 3); with `link_free`, without its links,
    /// which a cycle makes wait.
    async fn create(
        &mut self,
        input: &Input,
        send_id: bool,
        said: Option<String>,
        link_free: bool,
    ) -> Result<Made, Fatal> {
        let file = input.file.to_string_lossy();
        let r = self.remote(input);
        let mut body = input.fields.clone();
        let mut left_out = Vec::new();
        if link_free {
            let fields = r.schema.data();
            body.retain(|k, _| {
                let link = fields.iter().find(|f| &f.name == k).is_some_and(|f| {
                    matches!(
                        f.kind,
                        FieldKind::RichText { .. }
                            | FieldKind::Relationship { .. }
                            | FieldKind::Upload { .. }
                    )
                }) || input.refs.iter().any(|r| r.at.split('.').next() == Some(k));
                if link {
                    left_out.push(k.clone());
                }
                !link
            });
        }
        let keys: Vec<String> = input.fields.keys().cloned().collect();
        let refused = refused(r, &input.fields, &keys, "create");
        if !refused.is_empty() {
            self.out.fail(&file, &refused);
            return Ok(Made::Failed);
        }
        let path = format!("api/{}", client::segment(&input.collection)?);
        let mut said = said;
        let mut answer = Ok(Value::Null);
        if !self.dry_run {
            let mut sent = Value::Object(body);
            if let (true, Some(id)) = (send_id, input.id) {
                sent["id"] = id.to_string().into();
            }
            answer = self.send(Method::POST, &path, &sent).await?;
            if send_id && matches!(answer, Err((409, _))) {
                if r.schema.slug_field().is_none() {
                    answer = Err((409, vec![TAKEN.into()]));
                } else {
                    // Next run, the slug finds it.
                    sent.as_object_mut().map(|o| o.remove("id"));
                    said = Some("that id is taken here".into());
                    answer = self.send(Method::POST, &path, &sent).await?;
                }
            }
        }
        let doc = match answer {
            Ok(doc) => doc,
            Err((_, mut why)) => {
                if link_free {
                    why.push(CYCLE.into());
                }
                self.out.fail(&file, &why);
                return Ok(Made::Failed);
            }
        };
        let id = doc["id"].as_str().unwrap_or_default().to_owned();
        // Nothing could link it, read it back or PATCH it, and the run must go on.
        if !self.dry_run && client::segment(&id).is_err() {
            self.out
                .fail(&file, &[format!("POST /{path} answered without an id")]);
            return Ok(Made::Failed);
        }
        // `readDrafts: conditional` may hide the new draft, and a push that can't find it
        // creates it again.
        if !self.dry_run && r.access["readDrafts"] == "conditional" {
            let back = format!(
                "api/{}/{}?depth=0&draft=true",
                client::segment(&input.collection)?,
                client::segment(&id)?
            );
            let why = match find(self.client, &back).await {
                Ok(Some(_)) => None,
                Ok(None) => Some(format!(
                    "created {id}, but this key can't read it back; the next push would create it again"
                )),
                Err(Why::File(why)) => Some(format!("created {id}, but {why}")),
                Err(Why::Stop(f)) => return Err(f),
            };
            if let Some(why) = why {
                self.out.fail(&file, &[why]);
                return Ok(Made::Failed);
            }
        }
        if let Some(slug) = &input.slug
            && !id.is_empty()
        {
            self.ids
                .insert((input.collection.clone(), slug.clone()), id.clone());
        }
        let said = match (said, self.dry_run) {
            (Some(s), false) => Some(format!("new id {id}; {s}")),
            (s, _) => s,
        };
        if !left_out.is_empty() {
            return Ok(Made::Without {
                id,
                fields: left_out,
                said,
            });
        }
        self.created(input, said);
        Ok(Made::Whole)
    }

    /// PATCHes the links a cycle left out of the create, or update (`diff`), of `id`.
    async fn links(
        &mut self,
        input: &Input,
        id: &str,
        fields: &[String],
        said: Option<String>,
        diff: Option<Vec<String>>,
    ) -> Result<(), Fatal> {
        let refused = refused(self.remote(input), &input.fields, fields, "update");
        if !refused.is_empty() {
            self.out.fail(&input.file.to_string_lossy(), &refused);
            return Ok(());
        }
        let path = format!(
            "api/{}/{}?skipUnchanged=true",
            client::segment(&input.collection)?,
            client::segment(id)?
        );
        let body = Value::Object(
            fields
                .iter()
                .map(|k| (k.clone(), input.fields[k].clone()))
                .collect(),
        );
        match (self.send(Method::PATCH, &path, &body).await?, diff) {
            (Ok(_), Some(diff)) => {
                let name = name(input, id);
                self.out
                    .line(&format!("~ update {name}: {}", diff.join(", ")));
                self.out.updated += 1;
            }
            (Ok(_), None) => self.created(input, said),
            (Err((_, mut why)), _) => {
                why.push(CYCLE.into());
                self.out.fail(&input.file.to_string_lossy(), &why);
            }
        }
        Ok(())
    }

    fn created(&mut self, input: &Input, said: Option<String>) {
        let name = name(input, &input.id.map(|i| i.to_string()).unwrap_or_default());
        let file = input.file.to_string_lossy();
        self.out.line(&match said {
            Some(s) => format!("+ create {name} ({s})"),
            None => format!("+ create {name:<28} ({file})"),
        });
        self.out.created += 1;
    }

    /// Sends `body`: the answer, or the status and the file's failure, a 422's every error
    /// (spec D15). A refused key or an unreachable server stops the run. Never sent on a
    /// dry run. Never retried (spec F1).
    async fn send(
        &self,
        method: Method,
        path: &str,
        body: &Value,
    ) -> Result<Result<Value, (u16, Vec<String>)>, Fatal> {
        if self.dry_run {
            return Ok(Ok(Value::Null));
        }
        match self.client.send_json(method.clone(), path, body).await {
            Ok(v) => Ok(Ok(v)),
            Err(Failure::Status { status: 422, body }) if body["errors"].is_array() => {
                let errors = body["errors"].as_array().into_iter().flatten();
                let errors = errors.map(|e| {
                    let message = e["message"].as_str().unwrap_or_default();
                    match e["path"].as_str().unwrap_or_default() {
                        "" => message.to_owned(),
                        p => format!("{p}: {message}"),
                    }
                });
                Ok(Err((422, errors.collect())))
            }
            Err(e) => {
                let status = match &e {
                    Failure::Status { status, .. } => *status,
                    Failure::Stopped(_) => 0,
                };
                match failed(self.client, method.as_str(), path, e) {
                    Why::Stop(f) => Err(f),
                    Why::File(why) => Ok(Err((status, vec![why]))),
                }
            }
        }
    }
}

/// How lines name the document of `input`: by slug, else by `id`.
fn name(input: &Input, id: &str) -> String {
    let c = &input.collection;
    match (&input.slug, input.id) {
        (Some(s), _) => format!("{c}/{s}"),
        (None, Some(i)) => format!("{c}/{i}"),
        (None, None) => format!("{c}/{id}"),
    }
}

/// Each of `keys` (top-level fields of `fields`), and each field set inside them, that the
/// key's access says it can't `action` (`create` or `update`). Sent anyway, the server
/// would refuse or drop it, and every push would see a change.
fn refused(r: &Remote, fields: &Map<String, Value>, keys: &[String], action: &str) -> Vec<String> {
    let Some(access) = r.access.get("fields") else {
        return Vec::new();
    };
    let c = &r.schema.slug;
    let mut out = Vec::new();
    for k in keys {
        let mut paths = Vec::new();
        set_inside(fields.get(k), k, &mut paths);
        let top = access[k.as_str()][action] != true;
        let inner = paths
            .iter()
            .filter(|p| access.get(p.as_str()).is_some_and(|a| a[action] == false));
        for p in top.then_some(k).into_iter().chain(inner) {
            out.push(format!("this key can't {action} {} in {c}", q(p)));
        }
    }
    out
}

/// The dotted paths (no row indices, as `/api/access` lists them) set inside `v`, at `at`.
fn set_inside(v: Option<&Value>, at: &str, out: &mut Vec<String>) {
    match v {
        Some(Value::Object(o)) => {
            for (k, v) in o {
                let p = join(at, k);
                set_inside(Some(v), &p, out);
                out.push(p);
            }
        }
        Some(Value::Array(rows)) => rows.iter().for_each(|r| set_inside(Some(r), at, out)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde::Deserialize;
    use serde_json::json;
    use tachyon_core::CollectionSchema;

    use super::*;
    use crate::content::Remote;

    const ID: &str = "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f70";

    fn remote(schema: Value, access: Value) -> Remote {
        Remote {
            schema: CollectionSchema::deserialize(&schema).unwrap(),
            drafts: false,
            access,
        }
    }

    fn site() -> Site {
        let read = json!({"read": true});
        let mut collections = BTreeMap::new();
        let posts = json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"name": "slug", "type": "slug"},
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "editor", "type": "relationship", "relationTo": ["authors", "editors"]},
            {"name": "related", "type": "relationship", "relationTo": "posts", "hasMany": true},
            {"name": "cover", "type": "upload", "relationTo": "media"},
            {"name": "content", "type": "richText", "relationTo": ["posts"]},
            {"name": "seo", "type": "group", "fields": [
                {"name": "summary", "type": "richText", "relationTo": ["posts"]}
            ]},
            {"name": "sections", "type": "array", "fields": [{"name": "text", "type": "richText"}]},
        ]});
        collections.insert("posts".into(), remote(posts, read.clone()));
        let pages = json!({"slug": "pages", "fields": [
            {"name": "title", "type": "text"},
            {"name": "handle", "type": "slug"},
            {"name": "content", "type": "richText"},
            {"name": "aside", "type": "richText"},
        ]});
        collections.insert("pages".into(), remote(pages, read.clone()));
        let notes = json!({"slug": "notes", "fields": [
            {"name": "title", "type": "text"},
            {"name": "secret", "type": "text"},
        ]});
        let notes_access = json!({"read": true, "fields": {
            "title": {"read": true, "create": true, "update": true},
            "secret": {"read": false, "create": true, "update": true},
        }});
        collections.insert("notes".into(), remote(notes, notes_access));
        let docs = json!({"slug": "docs", "fields": [
            {"name": "title", "type": "text"},
            {"name": "slug", "type": "slug"},
        ]});
        let docs_access = json!({"read": true, "fields": {
            "title": {"read": true, "create": true, "update": true},
            "slug": {"read": false, "create": true, "update": true},
        }});
        collections.insert("docs".into(), remote(docs, docs_access));
        Site {
            collections,
            globals: BTreeMap::new(),
            allow_id_on_create: false,
        }
    }

    fn read(collection: &str, file: &str, src: &str) -> Result<Input, Vec<String>> {
        read_document(&site(), collection, Path::new(file), src)
    }

    fn fails(collection: &str, file: &str, src: &str) -> Vec<String> {
        read(collection, file, src).expect_err("the file was let through")
    }

    #[test]
    fn shown_escapes_control_and_bidi_characters() {
        assert_eq!(shown("a\nb\u{7}"), "a\\nb\\u{7}");
        assert_eq!(shown("evil\u{202e}gpj.md"), "evil\\u{202e}gpj.md");
        assert_eq!(
            shown("\u{200b}\u{2066}\u{feff}"),
            "\\u{200b}\\u{2066}\\u{feff}"
        );
        // Line and paragraph separators, tag characters and the rest of Cf.
        assert_eq!(shown("\u{2028}\u{2029}"), "\\u{2028}\\u{2029}");
        assert_eq!(shown("\u{e0041}\u{e0001}"), "\\u{e0041}\\u{e0001}");
        assert_eq!(shown("\u{600}\u{ad}\u{1d173}"), "\\u{600}\\u{ad}\\u{1d173}");
        // A backslash is doubled, so text spelling an escape reads apart from one.
        assert_eq!(shown("a\\nb"), "a\\\\nb");
        assert_ne!(shown("a\\nb"), shown("a\nb"));
        // Escaped once: quotes and apostrophes stay as they are.
        assert_eq!(shown("can't \"x\""), "can't \"x\"");
        assert_eq!(shown("café ✗ posts/a"), "café ✗ posts/a");
    }

    #[test]
    fn fields_the_key_cant_write_are_refused() {
        let schema = json!({"slug": "notes", "fields": [
            {"name": "title", "type": "text"},
            {"name": "seo", "type": "group", "fields": [
                {"name": "title", "type": "text"}, {"name": "note", "type": "text"}
            ]},
        ]});
        let access = json!({"read": true, "fields": {
            "title": {"read": true, "create": false, "update": true},
            "seo": {"read": true, "create": true, "update": true},
            "seo.title": {"read": true, "create": true, "update": false},
            "seo.note": {"read": true, "create": true, "update": true},
        }});
        let r = remote(schema, access);
        let fields = json!({"title": "A", "seo": {"title": "B"}});
        let fields = fields.as_object().unwrap();
        let keys = ["title".to_owned(), "seo".to_owned()];
        assert_eq!(
            refused(&r, fields, &keys, "create"),
            ["this key can't create `title` in notes"]
        );
        assert_eq!(
            refused(&r, fields, &keys, "update"),
            ["this key can't update `seo.title` in notes"]
        );
        // Only what the file sets counts.
        let only_note = json!({"seo": {"note": "C"}});
        let keys = ["seo".to_owned()];
        assert!(refused(&r, only_note.as_object().unwrap(), &keys, "update").is_empty());
        // An access entry without field answers refuses nothing.
        let open = remote(json!({"slug": "n", "fields": []}), json!({"read": true}));
        assert!(refused(&open, fields, &keys, "create").is_empty());
    }

    #[test]
    fn unknown_keys_fail_before_any_request() {
        let errors = fails("posts", "posts/a.md", "---\ntitle: A\nsubtitle: B\n---\n");
        assert_eq!(errors, ["`subtitle` isn't a field of posts"]);
        // A field the key's access says it can't read is named as such.
        let errors = fails("notes", "notes/a.md", "---\ntitle: A\nsecret: B\n---\n");
        assert_eq!(errors, ["the key can't read `secret`"]);
        let errors = fails("posts", "posts/a.json", r#"{"_body": "content"}"#);
        assert_eq!(errors, ["`_body` isn't a field of posts"]);
        let errors = fails("posts", "posts/a.json", r#"{"a\u0007b": 1}"#);
        assert_eq!(errors, ["`a\u{7}b` isn't a field of posts"]);
        assert_eq!(shown(&errors[0]), "`a\\u{7}b` isn't a field of posts");
        let errors = fails("nope", "nope/a.md", "");
        assert_eq!(errors, ["`nope` isn't a collection you can read"]);
    }

    #[test]
    fn users_are_refused() {
        assert_eq!(fails("users", "users/ann.md", ""), [NO_USERS]);
    }

    #[test]
    fn status_key_says_rename() {
        let errors = fails("posts", "posts/a.md", "---\nstatus: today\n---\n");
        assert_eq!(errors, ["status is set by publishing; rename the field"]);
    }

    #[test]
    fn reserved_built_ins_fail() {
        let src = "---\ncreatedAt: x\nupdatedAt: x\npublishedAt: x\nid: nope\n---\n";
        let errors = fails("posts", "posts/a.md", src);
        assert_eq!(
            errors,
            [
                "`createdAt` is set by the server",
                "`updatedAt` is set by the server",
                "`publishedAt` is set by the server",
                "`id` isn't a UUID",
            ]
        );
        let input = read("posts", "posts/a.md", &format!("---\nid: {ID}\n---\n")).unwrap();
        assert_eq!(input.id, Some(Uuid::parse_str(ID).unwrap()));
        assert!(!input.fields.contains_key("id"));
    }

    #[test]
    fn the_file_name_is_the_slug() {
        let input = read(
            "posts",
            "posts/2026/hello-world.md",
            "---\ntitle: Hi\n---\n",
        )
        .unwrap();
        assert_eq!(input.collection, "posts");
        assert_eq!(input.file, Path::new("posts/2026/hello-world.md"));
        assert_eq!(input.slug.as_deref(), Some("hello-world"));
        assert!(input.slug_from_name);
        assert_eq!(input.fields["slug"], "hello-world");
        assert_eq!(input.fields["title"], "Hi");
        // A slug key wins over the file name, which then needn't be a slug.
        let input = read("posts", "posts/Hello World.md", "---\nslug: hi\n---\n").unwrap();
        assert_eq!(input.slug.as_deref(), Some("hi"));
        assert!(!input.slug_from_name);
    }

    #[test]
    fn file_names_that_arent_slugs_fail() {
        for (file, needs) in [
            (
                "posts/Hello World.md",
                "`Hello World` isn't a slug; rename the file to hello-world.md or set slug:",
            ),
            (
                "posts/Intro.json",
                "`Intro` isn't a slug; rename the file to intro.json or set slug:",
            ),
            (
                "posts/!!.md",
                "`!!` isn't a slug; rename the file or set slug:",
            ),
        ] {
            let src = if file.ends_with(".json") { "{}" } else { "" };
            assert_eq!(fails("posts", file, src), [needs], "{file}");
        }
        // Composed, it's a slug as it is: slugify keeps letters beyond ASCII. Decomposed,
        // as macOS may spell it, it's read as NFC: the same slug.
        for file in ["posts/caf\u{e9}.md", "posts/cafe\u{301}.md"] {
            let input = read("posts", file, "").unwrap();
            assert_eq!(input.slug.as_deref(), Some("caf\u{e9}"), "{file}");
            assert_eq!(input.fields["slug"], "caf\u{e9}");
        }
        let errors = fails("posts", "posts/a.md", "---\nslug: Hello\n---\n");
        assert_eq!(errors, ["`Hello` isn't a slug; try hello"]);
        // In front matter `2026` is the slug "2026"; a JSON number is no slug.
        assert_eq!(
            read("posts", "posts/a.md", "---\nslug: 2026\n---\n")
                .unwrap()
                .slug
                .as_deref(),
            Some("2026")
        );
        let errors = fails("posts", "posts/a.json", r#"{"slug": 2026}"#);
        assert_eq!(
            errors,
            ["`slug` is a slug: write it as text, like hello-world"]
        );
        let errors = fails("posts", "posts/a.md", "---\nslug:\n---\n");
        let cleared =
            "`slug` can't be cleared: it names the document; remove `slug:` to use the file name";
        assert_eq!(errors, [cleared]);
        // An error quotes the name as it is on disk, not as NFC.
        let errors = fails("posts", "posts/Cafe\u{301} Bar.md", "");
        assert_eq!(
            errors,
            ["`Cafe\u{301} Bar` isn't a slug; rename the file to caf\u{e9}-bar.md or set slug:"]
        );
        // A slug field the key can't read is matched by the name but never sent.
        let input = read("docs", "docs/intro.md", "").unwrap();
        assert_eq!(input.slug.as_deref(), Some("intro"));
        assert!(input.fields.is_empty());
    }

    #[test]
    fn the_slug_field_uses_its_own_name() {
        let input = read("pages", "pages/Anything.md", "---\nhandle: about\n---\n").unwrap();
        assert_eq!(input.slug.as_deref(), Some("about"));
        assert_eq!(input.fields["handle"], "about");
        let errors = fails("pages", "pages/About Us.md", "");
        assert_eq!(
            errors,
            ["`About Us` isn't a slug; rename the file to about-us.md or set handle:"]
        );
        // With no slug field there's no slug at all.
        let input = read("notes", "notes/Any Name.md", "").unwrap();
        assert_eq!((input.slug, input.slug_from_name), (None, false));
    }

    #[test]
    fn body_goes_to_the_only_rich_text_field() {
        let src = "---\ntitle: Hi\nseo:\n  summary: A *short* one\nsections: [{text: b}]\n---\nHello *world*\n";
        let input = read("posts", "posts/hi.md", src).unwrap();
        assert_eq!(input.body_field.as_deref(), Some("content"));
        assert_eq!(
            input.fields["content"],
            json!({"format": "markdown", "value": "Hello *world*\n"})
        );
        // Rich text in front matter is Markdown too, nested included.
        assert_eq!(
            input.fields["seo"]["summary"],
            json!({"format": "markdown", "value": "A *short* one"})
        );
        assert_eq!(input.fields["sections"][0]["text"]["value"], "b");
        // Set twice, it's refused.
        let errors = fails("posts", "posts/hi.md", "---\ncontent: x\n---\nbody\n");
        assert_eq!(
            errors,
            ["`content` is set twice: in front matter and by the body"]
        );
    }

    #[test]
    fn several_need_underscore_body() {
        let errors = fails("pages", "pages/a.md", "Hello\n");
        assert_eq!(
            errors,
            [
                "pages has several rich text fields; pick one for the body with _body: content, aside"
            ]
        );
        let input = read("pages", "pages/a.md", "---\n_body: aside\n---\nHello\n").unwrap();
        assert_eq!(input.body_field.as_deref(), Some("aside"));
        assert_eq!(input.fields["aside"]["value"], "Hello\n");
        let errors = fails("pages", "pages/a.md", "---\n_body: title\n---\nHello\n");
        assert_eq!(
            errors,
            ["`_body` names `title`, which isn't a rich text field of pages"]
        );
    }

    #[test]
    fn a_body_with_no_rich_text_field_fails() {
        let errors = fails("notes", "notes/a.md", "Hello\n");
        assert_eq!(
            errors,
            ["notes has no rich text field, so the body has nowhere to go"]
        );
    }

    #[test]
    fn a_blank_body_sets_nothing() {
        let input = read("posts", "posts/a.md", "---\ntitle: A\n---\n\n  \n").unwrap();
        assert_eq!(input.body_field, None);
        assert!(!input.fields.contains_key("content"));
        // A file with no front matter and a blank body sets only the slug.
        let input = read("notes", "notes/a.md", "\n").unwrap();
        assert!(input.fields.is_empty());
    }

    #[test]
    fn null_clears() {
        let input = read("posts", "posts/a.md", "---\ncontent:\nauthor: ~\n---\n").unwrap();
        assert_eq!(input.fields["content"], Value::Null);
        assert_eq!(input.fields["author"], Value::Null);
        assert!(input.refs.is_empty());
    }

    #[test]
    fn relationships_by_slug_and_id() {
        let src = format!(
            "---\nauthor: authors/ann\neditor: editors/bo\nrelated: [intro, {{id: {ID}}}]\ncover: media:{ID}\n---\n"
        );
        let input = read("posts", "posts/a.md", &src).unwrap();
        let slug_ref = |at: &str, collection: &str, slug: &str| SlugRef {
            at: at.into(),
            collection: collection.into(),
            slug: slug.into(),
            line: None,
            rich: false,
        };
        assert_eq!(
            input.refs,
            [
                slug_ref("author", "authors", "ann"),
                slug_ref("editor.value", "editors", "bo"),
                slug_ref("related.0", "posts", "intro"),
            ]
        );
        assert_eq!(input.fields["author"], "ann");
        assert_eq!(
            input.fields["editor"],
            json!({"relationTo": "editors", "value": "bo"})
        );
        // {id} is put as the API takes it.
        assert_eq!(input.fields["related"], json!(["intro", ID]));
        assert_eq!(input.fields["cover"], ID);
        let input = read("posts", "posts/a.md", "---\nauthor: ann\n---\n").unwrap();
        assert_eq!(input.refs, [slug_ref("author", "authors", "ann")]);
        let src =
            format!("---\neditor: {{relationTo: editors, id: {ID}}}\ncover: {{id: {ID}}}\n---\n");
        let input = read("posts", "posts/a.md", &src).unwrap();
        assert_eq!(
            input.fields["editor"],
            json!({"relationTo": "editors", "value": ID})
        );
        assert_eq!(input.fields["cover"], ID);
        // A single-target field takes relationTo only when it names its own target.
        let src = format!("---\nauthor: {{relationTo: authors, id: {ID}}}\n---\n");
        assert_eq!(
            read("posts", "posts/a.md", &src).unwrap().fields["author"],
            ID
        );
        let src = format!("---\nauthor: {{relationTo: editors, id: {ID}}}\n---\n");
        assert_eq!(
            fails("posts", "posts/a.md", &src),
            ["author: this field links only to authors; drop relationTo"]
        );
        // Only the hyphenated form is an id: the same digits run together are a slug.
        let plain = ID.replace('-', "");
        let input = read(
            "posts",
            "posts/a.md",
            &format!("---\nauthor: {plain}\n---\n"),
        );
        assert_eq!(input.unwrap().refs, [slug_ref("author", "authors", &plain)]);

        for (line, error) in [
            (
                "editor: ann",
                "editor: `ann` names no collection; write authors/ann or editors/ann",
            ),
            (
                "author: posts/ann",
                "author: `posts/ann`: it links to authors",
            ),
            ("author: Ann", "author: `Ann` isn't a slug"),
            ("author: {id: nope}", "author: `id` isn't a UUID"),
            (
                "editor: {id: 0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f70}",
                "editor: `{id}` names no collection; write {relationTo, value}",
            ),
            (
                "editor: {relationTo: posts, id: 0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f70}",
                "editor: `posts`: it links to authors, editors",
            ),
            (
                "cover: ./img/cover.png",
                "cover: local files are uploaded in a later release",
            ),
            (
                "cover: https://x.test/a.png",
                "cover: `https://x.test/a.png` isn't an upload: write media:<id>, {id: …} or a path beside this file",
            ),
            (
                "cover: media:nope",
                "cover: `media:nope` isn't media:<id> or media:<collection>/<id>",
            ),
        ] {
            assert_eq!(
                fails("posts", "posts/a.md", &format!("---\n{line}\n---\n")),
                [error]
            );
        }
        let input = read(
            "posts",
            "posts/a.md",
            &format!("---\ncover: media:media/{ID}\n---\n"),
        );
        assert_eq!(input.unwrap().fields["cover"], ID);
    }

    #[test]
    fn json_files_read_the_same_and_carry_published() {
        let src = format!(
            r##"{{"id": "{ID}", "title": "Hi", "author": "ann", "related": ["{ID}"],
                 "content": "# Hi", "_status": "draft", "_published": {{"title": "Old"}}}}"##
        );
        let input = read("posts", "posts/hello.json", &src).unwrap();
        assert_eq!(input.id, Some(Uuid::parse_str(ID).unwrap()));
        assert_eq!(input.slug.as_deref(), Some("hello"));
        assert_eq!(input.status, Some(Status::Draft));
        assert_eq!(
            input.published,
            Some(json!({"title": "Old"}).as_object().unwrap().clone())
        );
        assert_eq!(
            input.fields["content"],
            json!({"format": "markdown", "value": "# Hi"})
        );
        // An id stays an id, as a JSON pull writes it.
        assert_eq!(input.fields["related"], json!([ID]));
        assert_eq!(input.refs.len(), 1);
        assert_eq!(input.body_field, None);

        let errors = fails("posts", "posts/a.md", "---\n_published: {title: x}\n---\n");
        assert_eq!(errors, ["`_published` isn't a field of posts"]);
        assert_eq!(
            fails("posts", "posts/a.json", "[]"),
            ["a .json document is one object"]
        );
        // A repeated key is refused at any depth, naming it.
        let errors = fails("posts", "posts/a.json", r#"{"slug": "a", "slug": "b"}"#);
        assert!(
            errors[0].starts_with("`slug` is in the file twice"),
            "{errors:?}"
        );
        let src = r#"{"seo": {"summary": "a", "summary": "b"}}"#;
        let errors = fails("posts", "posts/a.json", src);
        assert!(
            errors[0].starts_with("`summary` is in the file twice"),
            "{errors:?}"
        );
        let errors = fails("posts", "posts/a.json", "{");
        assert!(errors[0].starts_with("isn't JSON: "), "{errors:?}");
        assert_eq!(
            fails("posts", "posts/a.json", r#"{"_status": "live"}"#),
            ["`_status` is draft or published"]
        );
        let md = read("posts", "posts/a.md", "---\n_status: published\n---\n").unwrap();
        assert_eq!(md.status, Some(Status::Published));
    }

    #[test]
    fn markdown_errors_carry_their_line() {
        // front matter is lines 1-3, so body line 9 is line 12 of the file
        let src = format!("---\ntitle: A\n---\n{}<div>\n", "x\n\n".repeat(4));
        let errors = fails("posts", "posts/a.md", &src);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].starts_with("content: line 12: raw HTML"),
            "{errors:?}"
        );

        let src = "---\ntitle: A\n---\nSee\n[intro](doc:posts/intro).\n";
        let input = read("posts", "posts/a.md", src).unwrap();
        assert_eq!(
            input.refs,
            [SlugRef {
                at: "content".into(),
                collection: "posts".into(),
                slug: "intro".into(),
                line: Some(5),
                rich: true,
            }]
        );
        // A link in front matter rich text is marked rich, with no file line.
        let src = "---\nseo:\n  summary: \"[intro](doc:posts/intro)\"\n---\n";
        let front = read("posts", "posts/a.md", src).unwrap();
        assert_eq!(
            front.refs,
            [SlugRef {
                at: "seo.summary".into(),
                collection: "posts".into(),
                slug: "intro".into(),
                line: None,
                rich: true,
            }]
        );
        // Rich text in front matter counts lines within its value, and says so.
        let src = "---\nseo:\n  summary: \"a\\n<div>\"\n---\n";
        let errors = fails("posts", "posts/a.md", src);
        assert!(
            errors[0].starts_with("seo.summary: line 2 of its value: raw HTML"),
            "{errors:?}"
        );
        // The body stays Markdown: the server resolves its links.
        assert_eq!(
            input.fields["content"]["value"],
            "See\n[intro](doc:posts/intro).\n"
        );
    }

    #[test]
    fn nested_keys_are_checked_as_top_level_ones_are() {
        let cards = json!({"slug": "cards", "fields": [
            {"name": "meta", "type": "group", "fields": [{"name": "note", "type": "text"}]},
            {"name": "rows", "type": "array", "fields": [{"name": "text", "type": "text"}]},
            {"name": "layout", "type": "blocks", "blocks": [
                {"slug": "quote", "fields": [{"name": "text", "type": "text"}]},
            ]},
        ]});
        let all = json!({"read": true, "create": true, "update": true});
        // what the schema was pruned of, writable but unreadable
        let hidden = json!({"read": false, "create": true, "update": true});
        let access = json!({"read": true, "fields": {
            "meta": all, "meta.note": all, "meta.secret": hidden,
            "rows": all, "rows.text": all, "rows.hidden": hidden,
            "layout": all, "layout.text": all,
        }});
        let site = Site {
            collections: BTreeMap::from([("cards".to_owned(), remote(cards, access))]),
            globals: BTreeMap::new(),
            allow_id_on_create: false,
        };
        let read = |src: &str| read_document(&site, "cards", Path::new("cards/a.json"), src);
        let ok = format!(
            r#"{{"meta": {{"note": "n"}}, "rows": [{{"text": "a"}}],
                "layout": [{{"id": "{ID}", "blockType": "quote", "text": "q"}}]}}"#
        );
        assert!(read(&ok).is_ok(), "{:?}", read(&ok));
        let bad = r#"{"meta": {"note": "n", "titel": "x", "secret": "s"},
            "rows": [{"text": "a"}, {"text": "b", "hidden": "h", "txet": "t"}],
            "layout": [{"blockType": "quote", "text": "q", "blockName": "b"}]}"#;
        let mut errors = read(bad).unwrap_err();
        errors.sort();
        assert_eq!(
            errors,
            [
                "`layout.0.blockName` isn't a field of cards",
                "`meta.titel` isn't a field of cards",
                "`rows.1.txet` isn't a field of cards",
                "the key can't read `meta.secret`",
                "the key can't read `rows.1.hidden`",
            ]
        );
        // A row of no known block type says so once, not once a key.
        let untyped = r#"{"layout": [{"blockType": "hero", "text": "q"}, {"text": "q"}]}"#;
        assert_eq!(
            read(untyped).unwrap_err(),
            [
                "`layout.0.blockType`: cards has no block `hero`",
                "`layout.1`: needs a blockType",
            ]
        );
        // front matter too
        let errors = fails("posts", "posts/a.md", "---\nseo:\n  titel: x\n---\n");
        assert_eq!(errors, ["`seo.titel` isn't a field of posts"]);
    }

    mod differing {
        use super::*;

        const A: &str = "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f71";
        const B: &str = "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f72";

        fn schema() -> CollectionSchema {
            CollectionSchema::deserialize(&json!({"slug": "posts", "fields": [
                {"name": "title", "type": "text"},
                {"name": "count", "type": "number"},
                {"name": "when", "type": "date"},
                {"name": "seo", "type": "group", "fields": [
                    {"name": "title", "type": "text"},
                    {"name": "summary", "type": "text"},
                    {"name": "body", "type": "richText"},
                ]},
                {"name": "rows", "type": "array", "fields": [
                    {"name": "text", "type": "text"},
                    {"name": "n", "type": "number"},
                    {"name": "body", "type": "richText"},
                    {"name": "at", "type": "date"},
                ]},
                {"name": "layout", "type": "blocks", "blocks": [
                    {"slug": "quote", "fields": [{"name": "text", "type": "text"}]},
                ]},
                {"name": "content", "type": "richText", "relationTo": ["posts"], "blocks": [
                    {"slug": "callout", "fields": [
                        {"name": "note", "type": "text"},
                        {"name": "tone", "type": "text", "default": "info"},
                    ]},
                ]},
                {"name": "extra", "type": "group", "fields": [
                    {"type": "row", "fields": [
                        {"type": "collapsible", "label": "More", "fields": [
                            {"name": "note", "type": "richText"},
                        ]},
                    ]},
                ]},
            ]}))
            .unwrap()
        }

        fn ids(to: &str, slug: &str) -> Option<String> {
            (to == "posts" && slug == "intro").then(|| A.to_owned())
        }

        fn diff(stored: Value, input: Value) -> Vec<String> {
            let (Value::Object(stored), Value::Object(input)) = (stored, input) else {
                panic!("objects only")
            };
            differing(&schema(), &stored, &input, &ids)
        }

        #[test]
        fn equal_rows_without_ids_are_equal() {
            // Array rows have no id of their own here; block rows do.
            let stored = json!({
                "rows": [{"text": "a", "n": 1}, {"text": "b", "n": 2}],
                "layout": [
                    {"id": A, "blockType": "quote", "text": "q"},
                    {"id": B, "blockType": "quote", "text": "r"},
                ],
            });
            let same = json!({
                "rows": [{"text": "a", "n": 1.0}, {"text": "b", "n": 2}],
                "layout": [{"blockType": "quote", "text": "q"}, {"blockType": "quote", "text": "r"}],
            });
            assert_eq!(diff(stored.clone(), same), Vec::<String>::new());
            // A key the schema doesn't name couldn't be read back, so `differing` would
            // pass it over: the reader refuses it first.
            let site = Site {
                collections: BTreeMap::from([(
                    "posts".to_owned(),
                    remote(
                        serde_json::to_value(schema()).unwrap(),
                        json!({"read": true}),
                    ),
                )]),
                globals: BTreeMap::new(),
                allow_id_on_create: false,
            };
            let src = r#"{"rows": [{"text": "a", "n": 1}, {"text": "b", "n": 2, "secret": "s"}]}"#;
            let errors = read_document(&site, "posts", Path::new("posts/a.json"), src);
            assert_eq!(
                errors,
                Err(vec!["`rows.1.secret` isn't a field of posts".into()])
            );
            let changed = json!({"rows": [{"text": "a", "n": 1}, {"text": "c", "n": 2}]});
            assert_eq!(diff(stored.clone(), changed), ["rows"]);
            let more = json!({"rows": [{"text": "a", "n": 1}, {"text": "b", "n": 2}, {}]});
            assert_eq!(diff(stored.clone(), more), ["rows"]);
            // An id the file does send is compared.
            let swapped = json!({"layout": [
                {"id": B, "blockType": "quote", "text": "q"},
                {"id": A, "blockType": "quote", "text": "r"},
            ]});
            assert_eq!(diff(stored, swapped), ["layout"]);
        }

        #[test]
        fn dates_compare_as_instants() {
            let stored = json!({"when": "2026-10-28T00:00:00Z"});
            for same in [
                "2026-10-28T00:00:00.000+00:00",
                "2026-10-28T00:00:00Z",
                "2026-10-28T01:00:00+01:00",
            ] {
                assert_eq!(
                    diff(stored.clone(), json!({"when": same})),
                    Vec::<String>::new()
                );
            }
            let later = json!({"when": "2026-10-28T00:00:01Z"});
            assert_eq!(diff(stored.clone(), later), ["when"]);
            assert_eq!(diff(stored, json!({"when": "soon"})), ["when"]);
        }

        #[test]
        fn numbers_compare_by_value() {
            let stored = json!({"count": 3});
            assert_eq!(
                diff(stored.clone(), json!({"count": 3.0})),
                Vec::<String>::new()
            );
            assert_eq!(diff(stored.clone(), json!({"count": 3.5})), ["count"]);
            assert_eq!(diff(stored, json!({"count": "3"})), ["count"]);
            // 2^53 + 1 isn't the float 2^53, though `as f64` would say so.
            let big = json!({"count": 9_007_199_254_740_993_i64});
            assert_eq!(
                diff(big, json!({"count": 9_007_199_254_740_992.0})),
                ["count"]
            );
        }

        /// `md` as the server stores it: links by id, block ids given, defaults filled.
        fn stored_markdown(md: &str) -> Value {
            let kind = schema().data()[6].kind.clone();
            let mut doc = richtext::from_markdown(md, &kind).unwrap();
            richtext::slug_refs_mut(&mut doc, &kind, &mut |_, link| {
                link.remove("line");
                link.remove("slug");
                link.insert("value".into(), A.into());
            });
            let content = doc["content"].as_array_mut().unwrap();
            for node in content.iter_mut().filter(|n| n["type"] == "block") {
                node["attrs"]["id"] = B.into();
                node["attrs"]["fields"]["tone"] = "info".into();
            }
            // what Markdown can't say: an empty paragraph beside others
            content.insert(1, json!({"type": "paragraph"}));
            doc
        }

        #[test]
        fn markdown_equal_after_normalisation() {
            let md = "See [the intro](doc:posts/intro).\n\n:::callout{note=\"x\"}\n:::\n";
            let stored = json!({"content": stored_markdown(md)});
            let file = |md: &str| json!({"content": {"format": "markdown", "value": md}});
            assert_eq!(diff(stored.clone(), file(md)), Vec::<String>::new());
            let edited = md.replace("See", "Read");
            assert_eq!(diff(stored.clone(), file(&edited)), ["content"]);
            // A slug nothing can name never reads as equal.
            let other = md.replace("intro)", "outro)");
            assert_eq!(diff(stored.clone(), file(&other)), ["content"]);
            assert_eq!(diff(stored.clone(), file(":::nope\n")), ["content"]);
            assert_eq!(diff(json!({}), file(md)), ["content"]);
        }

        /// `md` as the server stores it in a plain rich text field, with an empty paragraph
        /// Markdown can't say.
        fn plain(md: &str) -> Value {
            let field: Field =
                serde_json::from_value(json!({"name": "b", "type": "richText"})).unwrap();
            let mut doc = richtext::from_markdown(md, &field.kind).unwrap();
            doc["content"]
                .as_array_mut()
                .unwrap()
                .insert(1, json!({"type": "paragraph"}));
            doc
        }

        fn file(md: &str) -> Value {
            json!({"format": "markdown", "value": md})
        }

        const MD: &str = "Hello *there*.\n\nAgain.\n";

        #[test]
        fn markdown_in_a_group_compares_after_normalisation() {
            let stored = json!({"seo": {"title": "t", "body": plain(MD)}});
            let same = json!({"seo": {"body": file(MD)}});
            assert_eq!(diff(stored.clone(), same), Vec::<String>::new());
            let changed = json!({"seo": {"body": file("Bye.\n")}});
            assert_eq!(diff(stored, changed), ["seo"]);
        }

        #[test]
        fn markdown_and_dates_in_a_row_compare_as_stored() {
            let stored = json!({"rows": [
                {"text": "a", "body": plain(MD), "at": "2026-10-28T00:00:00.000Z"},
            ]});
            let row = |body: &str, at: &str| json!({"rows": [{"text": "a", "body": file(body), "at": at}]});
            let same = row(MD, "2026-10-28T01:00:00+01:00");
            assert_eq!(diff(stored.clone(), same), Vec::<String>::new());
            let body = row("Bye.\n", "2026-10-28T00:00:00Z");
            assert_eq!(diff(stored.clone(), body), ["rows"]);
            let later = row(MD, "2026-10-28T00:00:01Z");
            assert_eq!(diff(stored, later), ["rows"]);
        }

        #[test]
        fn markdown_in_layout_fields_inside_a_group_is_read() {
            // `note` sits in a collapsible in a row in a group: data_fields flattens them.
            let stored = json!({"extra": {"note": plain(MD)}});
            let same = json!({"extra": {"note": file(MD)}});
            assert_eq!(diff(stored.clone(), same), Vec::<String>::new());
            let changed = json!({"extra": {"note": file("Bye.\n")}});
            assert_eq!(diff(stored, changed), ["extra"]);
        }

        #[test]
        fn unset_fields_never_differ() {
            let stored = json!({"title": "Hi", "count": 2, "seo": {"title": "t", "summary": "s"}});
            assert_eq!(diff(stored.clone(), json!({})), Vec::<String>::new());
            assert_eq!(
                diff(stored.clone(), json!({"title": "Hi"})),
                Vec::<String>::new()
            );
            // A group merges: what the file leaves out of it stays as stored.
            let part = json!({"seo": {"summary": "s"}});
            assert_eq!(diff(stored.clone(), part), Vec::<String>::new());
            assert_eq!(diff(stored.clone(), json!({"title": null})), ["title"]);
            assert_eq!(
                diff(json!({}), json!({"title": null})),
                Vec::<String>::new()
            );
        }

        #[test]
        fn a_changed_group_is_named_once() {
            let stored = json!({"title": "Hi", "seo": {"title": "t", "summary": "s"}});
            let input = json!({"title": "Hi", "seo": {"title": "T", "summary": "S"}});
            assert_eq!(diff(stored, input), ["seo"]);
        }
    }
}

#[cfg(test)]
mod matching {
    use std::collections::{BTreeMap, HashSet};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use reqwest::Method;
    use serde::Deserialize;
    use serde_json::json;
    use tachyon_core::CollectionSchema;

    use super::*;
    use crate::client::{self, Client};
    use crate::content::{Remote, load_site, support};

    /// A client for `key` on the server at `port`, and the site it sees.
    async fn connect(port: u16, key: &str) -> (Client, Site) {
        let base = client::server_url(&format!("http://127.0.0.1:{port}")).unwrap();
        let client = client::connect(base, key).unwrap();
        let access = client.first_contact().await.unwrap();
        let site = load_site(&client, access).await.unwrap();
        (client, site)
    }

    fn input(site: &Site, collection: &str, file: &str, src: &str) -> Input {
        read_document(site, collection, Path::new(file), src).unwrap()
    }

    /// Creates a document in `collection` as the Admin: its id.
    async fn make(admin: &support::Admin, collection: &str, body: Value) -> String {
        let (status, res) = admin
            .send(Method::POST, &format!("/api/{collection}"), Some(body))
            .await;
        assert_eq!(status, 201, "{res}");
        res["id"].as_str().unwrap().to_owned()
    }

    /// A new Editor's API key with `scopes`.
    async fn editor_key(admin: &support::Admin, scopes: &[&str]) -> String {
        let (email, password) = ("ed@example.com", support::PASSWORD);
        let ed = json!({"email": email, "name": "Ed", "password": password, "role": "editor"});
        let (status, res) = admin.send(Method::POST, "/api/users", Some(ed)).await;
        assert_eq!(status, 201, "{res}");
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let login = json!({"email": email, "password": password, "bearer": true});
        let res: Value = http
            .post(format!("{}/api/auth/login", admin.base))
            .json(&login)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let token = res["token"].as_str().unwrap();
        let res: Value = http
            .post(format!("{}/api/auth/keys", admin.base))
            .bearer_auth(token)
            .json(&json!({"name": "push", "scopes": scopes}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        res["key"]
            .as_str()
            .unwrap_or_else(|| panic!("{res}"))
            .to_owned()
    }

    fn existing(m: &Matched) -> (String, &Map<String, Value>, &str, Option<&str>) {
        match m {
            Matched::Existing {
                id,
                stored,
                status,
                said,
                updated_at,
            } => {
                assert!(!updated_at.is_empty(), "{stored:?}");
                (id.to_string(), stored, status, said.as_deref())
            }
            other => panic!("not matched: {other:?}"),
        }
    }

    fn failed(m: &Matched) -> &str {
        match m {
            Matched::Failed(why) => why,
            other => panic!("didn't fail: {other:?}"),
        }
    }

    async fn posts(admin: &support::Admin) {
        let schema = json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "slug", "type": "slug"},
        ]});
        support::apply_schema(admin, schema).await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn id_then_slug_then_create(pool: sqlx::PgPool) {
        let (port, admin) = support::serve(pool).await;
        posts(&admin).await;
        // Drafts read only where the title is open: the rest are found by their published copy.
        let notes = json!({"slug": "notes", "versions": {"drafts": true},
            "access": {"readDrafts": {"title": "open"}},
            "fields": [{"name": "title", "type": "text"}, {"name": "slug", "type": "slug"}]});
        support::apply_schema(&admin, notes).await;
        let site_schema = json!({"slug": "site", "kind": "global",
            "fields": [{"name": "title", "type": "text"}]});
        support::apply_schema(&admin, site_schema).await;
        let first = make(&admin, "posts", json!({"title": "One", "slug": "first"})).await;
        let second = make(&admin, "posts", json!({"title": "Two", "slug": "second"})).await;
        let hidden = make(&admin, "notes", json!({"title": "shut", "slug": "hidden"})).await;
        let (status, res) = admin
            .send(Method::POST, &format!("/api/notes/{hidden}/publish"), None)
            .await;
        assert_eq!(status, 200, "{res}");
        let (status, res) = admin
            .send(
                Method::PATCH,
                "/api/globals/site",
                Some(json!({"title": "S"})),
            )
            .await;
        assert_eq!(status, 200, "{res}");
        // An Admin reads every draft: the condition binds an Editor.
        let key = editor_key(
            &admin,
            &["posts:read:drafts", "notes:read:drafts", "site:read"],
        )
        .await;
        let (client, site) = connect(port, &key).await;
        assert_eq!(
            site.collections["notes"].access["readDrafts"],
            "conditional"
        );

        let stray = Uuid::now_v7();
        let inputs = [
            input(
                &site,
                "posts",
                "posts/first.md",
                &format!("---\nid: {first}\n---\n"),
            ),
            input(
                &site,
                "posts",
                "posts/second.md",
                &format!("---\nid: {stray}\n---\n"),
            ),
            input(&site, "posts", "posts/third.md", "---\ntitle: Three\n---\n"),
            input(
                &site,
                "posts",
                "posts/fourth.md",
                &format!("---\nid: {}\n---\n", Uuid::now_v7()),
            ),
            input(
                &site,
                "notes",
                "notes/other.md",
                &format!("---\nid: {hidden}\n---\n"),
            ),
            input(&site, "globals", "globals/site.md", "---\ntitle: T\n---\n"),
            // Published as hidden, its draft out of the key's sight.
            input(&site, "notes", "notes/hidden.md", ""),
        ];
        let found = match_all(&client, &site, &inputs).await.unwrap();

        let (id, stored, status, said) = existing(&found[0]);
        assert_eq!((id.as_str(), status, said), (first.as_str(), "draft", None));
        assert_eq!(stored["title"], "One");
        let (id, _, _, said) = existing(&found[1]);
        assert_eq!(id, second);
        let by_slug = format!("matched by slug; its id here is {second}");
        assert_eq!(said, Some(by_slug.as_str()));
        assert!(
            matches!(
                found[2],
                Matched::Create {
                    send_id: false,
                    said: None
                }
            ),
            "{:?}",
            found[2]
        );
        match &found[3] {
            Matched::Create {
                send_id: false,
                said: Some(s),
            } => {
                assert_eq!(s, "this server doesn't take ids on create")
            }
            other => panic!("{other:?}"),
        }
        // Its draft is hidden from the key, but it's this document all the same.
        let (id, stored, status, _) = existing(&found[4]);
        assert_eq!((id.as_str(), status), (hidden.as_str(), "published"));
        assert_eq!(stored["slug"], "hidden");
        let (_, stored, _, _) = existing(&found[5]);
        assert_eq!(stored["title"], "S");
        assert_eq!(
            failed(&found[6]),
            format!(
                "published as hidden on {hidden}, whose draft is hidden from this key; push with `id:` to pick it"
            )
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_renamed_draft_fails_naming_the_published_slug(pool: sqlx::PgPool) {
        let (port, admin) = support::serve(pool).await;
        posts(&admin).await;
        let id = make(
            &admin,
            "posts",
            json!({"title": "Hi", "slug": "hello-world"}),
        )
        .await;
        let (status, res) = admin
            .send(Method::POST, &format!("/api/posts/{id}/publish"), None)
            .await;
        assert_eq!(status, 200, "{res}");
        let rename = json!({"slug": "hello-there"});
        let (status, res) = admin
            .send(Method::PATCH, &format!("/api/posts/{id}"), Some(rename))
            .await;
        assert_eq!(status, 200, "{res}");
        let key = support::key(&admin, &["posts:read:drafts"]).await;
        let (client, site) = connect(port, &key).await;

        let inputs = [input(
            &site,
            "posts",
            "posts/hello-world.md",
            "---\ntitle: Hi\n---\n",
        )];
        let found = match_all(&client, &site, &inputs).await.unwrap();
        assert_eq!(
            failed(&found[0]),
            format!(
                "published as hello-world on {id}, whose draft is now hello-there; push with `id:` to pick it"
            )
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn two_drafts_sharing_a_slug_fail_naming_both(pool: sqlx::PgPool) {
        let (port, admin) = support::serve(pool).await;
        posts(&admin).await;
        let a = make(&admin, "posts", json!({"title": "A", "slug": "twin"})).await;
        let b = make(&admin, "posts", json!({"title": "B", "slug": "twin"})).await;
        let key = support::key(&admin, &["posts:read:drafts"]).await;
        let (client, site) = connect(port, &key).await;

        let found = match_all(
            &client,
            &site,
            &[input(&site, "posts", "posts/twin.md", "")],
        )
        .await
        .unwrap();
        let why = failed(&found[0]);
        assert!(why.contains(&a) && why.contains(&b), "{why}");
        assert!(
            why.starts_with("two documents here have the slug twin"),
            "{why}"
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn two_files_naming_one_document_both_fail(pool: sqlx::PgPool) {
        let (port, admin) = support::serve(pool).await;
        posts(&admin).await;
        let id = make(&admin, "posts", json!({"title": "A", "slug": "a"})).await;
        let key = support::key(&admin, &["posts:read:drafts"]).await;
        let (client, site) = connect(port, &key).await;

        let inputs = [
            // One by slug, one by id keeping that slug: the same document. (Renamed away
            // from it, the slug would be free for a.md, a new document.)
            input(&site, "posts", "posts/a.md", ""),
            input(
                &site,
                "posts",
                "posts/b.md",
                &format!("---\nid: {id}\nslug: a\n---\n"),
            ),
            // Two new files with one slug would make it twice.
            input(&site, "posts", "posts/c.md", "---\nslug: new\n---\n"),
            input(&site, "posts", "posts/new.md", ""),
            input(&site, "posts", "posts/d.md", ""),
        ];
        let found = match_all(&client, &site, &inputs).await.unwrap();
        assert_eq!(failed(&found[0]), "`posts/b.md` names the same document");
        assert_eq!(failed(&found[1]), "`posts/a.md` names the same document");
        assert_eq!(failed(&found[2]), "`posts/new.md` names the same document");
        assert_eq!(failed(&found[3]), "`posts/c.md` names the same document");
        assert!(matches!(found[4], Matched::Create { .. }), "{:?}", found[4]);
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_rename_onto_a_slug_another_file_claims_fails_both(pool: sqlx::PgPool) {
        let (port, admin) = support::serve(pool).await;
        posts(&admin).await;
        make(&admin, "posts", json!({"title": "X", "slug": "x"})).await;
        let y = make(&admin, "posts", json!({"title": "Y", "slug": "y"})).await;
        let z = make(&admin, "posts", json!({"title": "Z", "slug": "z"})).await;
        let key = support::key(&admin, &["posts:read:drafts"]).await;
        let (client, site) = connect(port, &key).await;

        let inputs = [
            // y renamed by id onto x, which another file matched
            input(&site, "posts", "posts/x.md", ""),
            input(
                &site,
                "posts",
                "posts/y.md",
                &format!("---\nid: {y}\nslug: x\n---\n"),
            ),
            // z renamed by id onto fresh, which another file creates
            input(&site, "posts", "posts/fresh.md", ""),
            input(
                &site,
                "posts",
                "posts/z.md",
                &format!("---\nid: {z}\nslug: fresh\n---\n"),
            ),
        ];
        let found = match_all(&client, &site, &inputs).await.unwrap();
        assert_eq!(failed(&found[0]), "`posts/y.md` names the same document");
        assert_eq!(failed(&found[1]), "`posts/x.md` names the same document");
        assert_eq!(failed(&found[2]), "`posts/z.md` names the same document");
        assert_eq!(
            failed(&found[3]),
            "`posts/fresh.md` names the same document"
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn refs_read_drafts_first_then_published_copies(pool: sqlx::PgPool) {
        let (port, admin) = support::serve(pool).await;
        posts(&admin).await;
        let pages = json!({"slug": "pages", "fields": [
            {"name": "related", "type": "relationship", "relationTo": "posts", "hasMany": true}]});
        support::apply_schema(&admin, pages).await;
        let fresh = make(&admin, "posts", json!({"title": "F", "slug": "fresh"})).await;
        let moved = make(&admin, "posts", json!({"title": "M", "slug": "old"})).await;
        let (status, res) = admin
            .send(Method::POST, &format!("/api/posts/{moved}/publish"), None)
            .await;
        assert_eq!(status, 200, "{res}");
        let rename = json!({"slug": "new"});
        let (status, res) = admin
            .send(Method::PATCH, &format!("/api/posts/{moved}"), Some(rename))
            .await;
        assert_eq!(status, 200, "{res}");
        let key = support::key(&admin, &["posts:read:drafts", "pages:read"]).await;
        let (client, site) = connect(port, &key).await;

        let src = r#"{"related": ["fresh", "new", "old"]}"#;
        let mut inputs = [input(&site, "pages", "pages/a.json", src)];
        let (failed, ids) = resolve_refs(
            &client,
            &site,
            &mut inputs,
            &HashSet::new(),
            &HashSet::new(),
        )
        .await
        .unwrap();
        assert_eq!(failed, [None]);
        // fresh is only a draft; new is only the draft's slug; old only the published copy's.
        assert_eq!(inputs[0].fields["related"], json!([fresh, moved, moved]));
        assert_eq!(
            ids.get(&("posts".to_owned(), "old".to_owned())),
            Some(&moved)
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn an_id_only_collection_fails_with_or_without_an_id_when_ids_are_off(
        pool: sqlx::PgPool,
    ) {
        let (port, admin) = support::serve(pool).await;
        let shelves = json!({"slug": "shelves", "fields": [{"name": "title", "type": "text"}]});
        support::apply_schema(&admin, shelves).await;
        let key = support::key(&admin, &["shelves:read", "shelves:write"]).await;
        let (client, site) = connect(port, &key).await;
        assert!(!site.allow_id_on_create);

        let id = Uuid::now_v7();
        let inputs = [
            input(
                &site,
                "shelves",
                "shelves/x.json",
                &format!(r#"{{"id": "{id}"}}"#),
            ),
            input(&site, "shelves", "shelves/y.json", r#"{"title": "Y"}"#),
        ];
        let found = match_all(&client, &site, &inputs).await.unwrap();
        assert_eq!(
            failed(&found[0]),
            "this server doesn't take ids on create and shelves has no slug field; turn on allow_id_on_create, or add a slug field"
        );
        assert_eq!(failed(&found[1]), "add a slug field to shelves, or an `id`");
        let (_, res) = admin.send(Method::GET, "/api/shelves", None).await;
        assert_eq!(res["docs"], json!([]), "no document was made");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn refs_become_ids_and_a_missing_one_fails_its_file(pool: sqlx::PgPool) {
        let (port, admin) = support::serve(pool).await;
        let authors = json!({"slug": "authors", "fields": [
            {"name": "name", "type": "text"}, {"name": "slug", "type": "slug"}]});
        support::apply_schema(&admin, authors).await;
        let posts = json!({"slug": "posts", "fields": [
            {"name": "slug", "type": "slug"},
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "editor", "type": "relationship", "relationTo": ["authors", "posts"]},
            {"name": "content", "type": "richText", "relationTo": ["posts"]},
        ]});
        support::apply_schema(&admin, posts).await;
        let ann = make(&admin, "authors", json!({"name": "Ann", "slug": "ann"})).await;
        let key = support::key(&admin, &["posts:read", "authors:read"]).await;
        let (client, site) = connect(port, &key).await;

        let ok = "---\nauthor: ann\neditor: authors/ann\n---\nSee [later](doc:posts/later).\n";
        let mut inputs = [
            input(&site, "posts", "posts/a.md", ok),
            input(
                &site,
                "posts",
                "posts/b.md",
                "---\nauthor: nope\n---\n[x](doc:posts/gone)\n",
            ),
        ];
        let created = HashSet::from([("posts".to_owned(), "later".to_owned())]);
        let (failed, ids) = resolve_refs(&client, &site, &mut inputs, &created, &HashSet::new())
            .await
            .unwrap();
        assert_eq!(failed[0], None);
        assert_eq!(inputs[0].fields["author"], ann.as_str());
        assert_eq!(
            inputs[0].fields["editor"],
            json!({"relationTo": "authors", "value": ann})
        );
        // Rich text stays Markdown: the server resolves its links.
        assert_eq!(inputs[0].fields["content"]["format"], "markdown");
        assert_eq!(
            failed[1].as_deref(),
            Some(
                "author: `authors/nope` isn't a document you can read; \
                 content: line 4: `posts/gone` isn't a document you can read"
            )
        );
        assert_eq!(
            ids.get(&("authors".to_owned(), "ann".to_owned())),
            Some(&ann)
        );
        admin.close().await;
    }

    /// A server answering every request `status` and `body`: its address, and each request
    /// line's path and query.
    async fn stub(status: u16, body: Value) -> (std::net::SocketAddr, Arc<Mutex<Vec<String>>>) {
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
            let (log, body) = (log.clone(), body.clone());
            async move {
                log.lock().unwrap().push(uri.to_string());
                let status = axum::http::StatusCode::from_u16(status).unwrap();
                (status, axum::Json(body))
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (addr, seen)
    }

    /// `posts`, with a slug field and links to itself, as a site the key sees.
    fn posts_site() -> Site {
        let schema = json!({"slug": "posts", "fields": [
            {"name": "slug", "type": "slug"},
            {"name": "related", "type": "relationship", "relationTo": "posts", "hasMany": true}]});
        let posts = Remote {
            schema: CollectionSchema::deserialize(&schema).unwrap(),
            drafts: false,
            access: json!({"read": true}),
        };
        Site {
            collections: BTreeMap::from([("posts".to_owned(), posts)]),
            globals: BTreeMap::new(),
            allow_id_on_create: false,
        }
    }

    fn client_at(base: &str) -> Client {
        client::connect(client::server_url(base).unwrap(), "k").unwrap()
    }

    #[tokio::test]
    async fn a_server_that_dies_mid_match_stops_the_run() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepted = Arc::new(AtomicUsize::new(0));
        let count = accepted.clone();
        // Answers the first connection's request with a 404, then drops every later
        // connection unanswered.
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                if count.fetch_add(1, Ordering::SeqCst) > 0 {
                    continue;
                }
                let mut req = Vec::new();
                let mut buf = [0u8; 1024];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = sock.read(&mut buf).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    req.extend_from_slice(&buf[..n]);
                }
                let res = "HTTP/1.1 404 Not Found\r\ncontent-type: application/json\r\n\
                           content-length: 2\r\nconnection: close\r\n\r\n{}";
                sock.write_all(res.as_bytes()).await.unwrap();
            }
        });
        let client = client_at(&format!("http://{addr}"));
        let site = posts_site();
        let inputs: Vec<Input> = (0..3)
            .map(|n| {
                input(
                    &site,
                    "posts",
                    &format!("posts/p{n}.md"),
                    &format!("---\nid: {}\n---\n", Uuid::now_v7()),
                )
            })
            .collect();
        let Err(Fatal(why)) = match_all(&client, &site, &inputs).await else {
            panic!("the run went on");
        };
        assert!(why.starts_with("couldn't reach"), "{why}");
        // The 404, then the first file's next lookup: no later file asked.
        assert_eq!(accepted.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_refused_key_stops_the_run() {
        let (addr, _) = stub(401, json!({"status": 401, "title": "Unauthorized"})).await;
        let client = client_at(&format!("http://{addr}"));
        let site = posts_site();
        let mut inputs = [input(
            &site,
            "posts",
            "posts/a.json",
            r#"{"related": ["b"]}"#,
        )];
        let Err(Fatal(why)) = match_all(&client, &site, &inputs).await else {
            panic!("match went on");
        };
        assert!(why.contains("refused the key (401)"), "{why}");
        let Err(Fatal(why)) = resolve_refs(
            &client,
            &site,
            &mut inputs,
            &HashSet::new(),
            &HashSet::new(),
        )
        .await
        else {
            panic!("resolve went on");
        };
        assert!(why.contains("refused the key (401)"), "{why}");
        // Any other status fails only the file.
        let (addr, _) = stub(500, json!({"status": 500, "title": "Boom"})).await;
        let client = client_at(&format!("http://{addr}"));
        let found = match_all(&client, &site, &inputs).await.unwrap();
        assert_eq!(failed(&found[0]), "GET /api/posts answered 500: Boom");
    }

    #[tokio::test]
    async fn endless_pages_stop_with_a_line() {
        let page = json!({"docs": [{"id": "x", "slug": "b"}], "hasNextPage": true});
        let (addr, seen) = stub(200, page).await;
        let client = client_at(&format!("http://{addr}"));
        let site = posts_site();
        let mut inputs = [input(
            &site,
            "posts",
            "posts/a.json",
            r#"{"related": ["b"]}"#,
        )];
        let (failed, _) = resolve_refs(
            &client,
            &site,
            &mut inputs,
            &HashSet::new(),
            &HashSet::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            failed[0].as_deref(),
            Some("related.0: GET /api/posts answered more than 100 pages")
        );
        assert_eq!(seen.lock().unwrap().len(), 100);

        // An empty page ends the list, whatever it says comes next.
        let (addr, seen) = stub(200, json!({"docs": [], "hasNextPage": true})).await;
        let client = client_at(&format!("http://{addr}"));
        let (failed, _) = resolve_refs(
            &client,
            &site,
            &mut inputs,
            &HashSet::new(),
            &HashSet::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            failed[0].as_deref(),
            Some("related.0: `posts/b` isn't a document you can read")
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_slug_too_long_for_the_url_fails_its_ref() {
        let (addr, seen) = stub(200, json!({"docs": [], "hasNextPage": false})).await;
        // A long base path leaves less room than one long, encoded slug needs.
        let client = client_at(&format!("http://{addr}/{}", "b".repeat(3500)));
        let site = posts_site();
        let long = "é".repeat(100);
        let src = json!({"related": ["short", long]}).to_string();
        let mut inputs = [input(&site, "posts", "posts/a.json", &src)];
        let (failed, _) = resolve_refs(
            &client,
            &site,
            &mut inputs,
            &HashSet::new(),
            &HashSet::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            failed[0].as_deref(),
            Some(
                format!(
                    "related.0: `posts/short` isn't a document you can read; \
                     related.1: `posts/{long}` is too long to look up on this server; link by {{id}}"
                )
                .as_str()
            )
        );
        for uri in seen.lock().unwrap().iter() {
            assert!(format!("http://{addr}{uri}").len() <= 4096, "{uri}");
        }
    }

    #[tokio::test]
    async fn slug_lookups_stay_under_4kb() {
        let (addr, seen) = stub(200, json!({"docs": [], "hasNextPage": false})).await;
        let client = client_at(&format!("http://{addr}/"));
        let site = posts_site();
        // Long slugs, some needing percent-encoding, so the URL is what splits them.
        let slugs: Vec<String> = (0..300)
            .map(|n| format!("café-{n:03}-{}", "x".repeat(80)))
            .collect();
        let mut input = input(
            &site,
            "posts",
            "posts/a.json",
            &json!({"related": slugs}).to_string(),
        );
        assert_eq!(input.refs.len(), 300);
        resolve_refs(
            &client,
            &site,
            std::slice::from_mut(&mut input),
            &HashSet::new(),
            &HashSet::new(),
        )
        .await
        .unwrap();

        let seen = seen.lock().unwrap();
        assert!(seen.len() >= 8, "{} requests", seen.len());
        let mut asked = Vec::new();
        for uri in seen.iter() {
            let url = format!("http://{addr}{uri}");
            assert!(url.len() <= 4096, "{} bytes", url.len());
            let list = url
                .split("[in]=")
                .nth(1)
                .unwrap()
                .split('&')
                .next()
                .unwrap();
            asked.extend(list.split(',').map(|s| {
                url::form_urlencoded::parse(format!("s={s}").as_bytes())
                    .next()
                    .unwrap()
                    .1
                    .into_owned()
            }));
        }
        asked.sort();
        assert_eq!(asked, slugs);
    }
}
