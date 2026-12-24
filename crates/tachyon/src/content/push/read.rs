//! Reading one local file into the fields a document is written with (spec D4).

use super::*;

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

/// A local file a document names (spec D7, M5): an image or a link in rich text, or an
/// upload field's path.
#[derive(Debug, Clone, PartialEq)]
pub struct Local {
    /// The field it's in: an upload field (`cover`, `gallery.1`), or a rich text field.
    pub at: String,
    /// Where errors about it say it is: `body: line 3`, `cover`.
    pub place: String,
    /// As written, from the file's folder.
    pub path: String,
    /// An image's alt text, for a new upload.
    pub alt: String,
    pub spot: Spot,
    /// The collections it may go to.
    pub targets: Vec<String>,
    /// In rich text: the field's kind, and the line of the file its Markdown starts on (none
    /// for a front matter value), to read it again once its images are put in.
    pub rich: Option<(FieldKind, Option<usize>)>,
}

/// What a [`Local`] is.
#[derive(Debug, Clone, PartialEq)]
pub enum Spot {
    /// An image in rich text: the bytes of the field's Markdown it takes.
    Image(std::ops::Range<usize>),
    /// A `::media:<path>{…}` directive in rich text: the bytes of its path.
    Directive(std::ops::Range<usize>),
    /// An upload field's value; `true` where it's `{relationTo, value}`.
    Field(bool),
    /// A relative link in rich text, which no upload takes yet (M5).
    Link,
    /// An upload folder's file: the document's own (spec D3).
    Own,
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
    /// Local files, still to upload.
    pub locals: Vec<Local>,
    /// The Markdown each rich text field holding a local image was read with, kept once
    /// its images are put in.
    pub markdown: BTreeMap<String, String>,
    /// In an upload folder, the upload the file is, once looked up: nil while it's still
    /// to upload (spec D3, D7).
    pub own: Option<(Uuid, Outcome)>,
}

pub(super) const STATUS: &str = "status is set by publishing; rename the field";

/// Reads a scalar as the string written, for the CLI's own keys and `id`.
pub(super) const TEXT: FieldKind = FieldKind::Slug { from: None };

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
        locals: Vec::new(),
        markdown: BTreeMap::new(),
        own: None,
    };
    let mut pick = None;
    for (k, v) in entries {
        match k.as_str() {
            "id" => match v.as_str().and_then(as_id) {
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
            _ => errors.push(format!(
                "{} isn't a field of {name} this key can see",
                q(&k)
            )),
        }
    }

    walk(
        remote.schema.data(),
        &mut input.fields,
        ("", ""),
        (&remote.access, name),
        (&mut input.refs, &mut input.locals),
        &mut errors,
        // A collection with drafts is written as a draft: `required` waits for a publish.
        !remote.schema.drafts(),
    );

    // The published copy pull writes: read as the top level is, its links by id.
    if let Some(published) = &mut input.published {
        if !remote.schema.drafts() {
            errors.push(format!("`_published`: {name} has no drafts"));
        }
        for k in published.keys() {
            let at = q(&format!("_published.{k}"));
            match readable(k) {
                Some(_) => {}
                None if remote.schema.data().iter().any(|f| &f.name == k) => {
                    errors.push(format!("the key can't read {at}"))
                }
                None => errors.push(format!("{at} isn't a field of {name} this key can see")),
            }
        }
        let (mut refs, mut locals) = (Vec::new(), Vec::new());
        walk(
            remote.schema.data(),
            published,
            ("_published", ""),
            (&remote.access, name),
            (&mut refs, &mut locals),
            &mut errors,
            true,
        );
        let ats = refs
            .into_iter()
            .map(|r| r.at)
            .chain(locals.into_iter().map(|l| l.at));
        for at in ats {
            let at = at.trim_end_matches(".value").to_owned();
            errors.push(format!(
                "{}: `_published` links by id, as pull writes it",
                q(&at)
            ));
        }
    }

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
                    (&mut input.refs, &mut input.locals),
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
        // An id-shaped name is how pull names a document with no slug (or one it can't
        // write): it's never the slug. The file's slug field, or null, says what is.
        let by_id = as_id(stem).is_some();
        match input.fields.get(&field.name) {
            Some(Value::String(s)) if is_slug(s) => input.slug = Some(s.clone()),
            Some(Value::String(s)) => {
                let fix = slugify(s);
                errors.push(match fix.is_empty() {
                    true => format!("{} isn't a slug", q(s)),
                    false => format!("{} isn't a slug; try {fix}", q(s)),
                });
            }
            Some(Value::Null) if by_id => {}
            Some(Value::Null) => errors.push(format!(
                "`{0}` can't be cleared: it names the document; remove `{0}:` to use the file name",
                field.name
            )),
            Some(_) => errors.push(format!(
                "`{}` is a slug: write it as text, like hello-world",
                field.name
            )),
            None if by_id && input.id.is_none() => errors.push(format!(
                "{} is an id, not a slug; set {}: or id:",
                q(on_disk),
                field.name
            )),
            None if by_id => {}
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
pub(super) fn q(s: &str) -> String {
    format!("`{s}`")
}

pub(super) fn as_markdown(src: &str) -> Value {
    json!({"format": "markdown", "value": src})
}

pub(super) fn join(prefix: &str, name: &str) -> String {
    match prefix {
        "" => name.into(),
        _ => format!("{prefix}.{name}"),
    }
}

/// Reads the values in `obj` by their fields, at any depth: rich text strings become
/// Markdown, links named by slug become `SlugRef`s, and `media:` uploads become ids.
/// `(prefix, path)` is where `obj` is, with and without row indices (`rows.0`, `rows`);
/// `(access, name)` the key's access entry and the collection's name; `full`, whether the
/// write is checked in full, `required` too, as the server checks it. Below the top level
/// (which `read_document` checks), keys go through `unread`: one that couldn't be read
/// back would never be seen to change.
pub(super) fn walk(
    fields: &[Field],
    obj: &mut Map<String, Value>,
    (prefix, path): (&str, &str),
    (access, name): (&Value, &str),
    (refs, locals): (&mut Vec<SlugRef>, &mut Vec<Local>),
    errors: &mut Vec<String>,
    full: bool,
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
                walk(
                    fields,
                    inner,
                    (&at, &p),
                    (access, name),
                    (refs, locals),
                    errors,
                    full,
                )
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
                    walk(
                        fields,
                        inner,
                        (&at, &p),
                        (access, name),
                        (refs, locals),
                        errors,
                        full,
                    );
                }
            }
            (FieldKind::RichText { .. }, v @ Value::String(_)) => {
                let src = v.as_str().unwrap_or_default();
                markdown(&at, &f.kind, src, None, (refs, locals), errors);
                *v = as_markdown(src);
            }
            // The API's own Markdown form is read as a Markdown string is, so its links by
            // slug wait for what they name.
            (FieldKind::RichText { .. }, Value::Object(o))
                if o.get("format").is_some_and(|f| f == "markdown")
                    && o.get("value").is_some_and(Value::is_string) =>
            {
                let src = o["value"].as_str().unwrap_or_default().to_owned();
                markdown(&at, &f.kind, &src, None, (refs, locals), errors);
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
                    true => media(v, &at, relation_to, locals, errors),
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
            // Options are in the schema: checked here, in the server's own words, so a dry
            // run catches what the server would refuse. A null clears the field; a blank
            // where it's required is refused as the server refuses it.
            (FieldKind::Select { .. } | FieldKind::Radio { .. }, v) if !v.is_null() => {
                let blank = match v {
                    Value::String(s) => s.trim().is_empty(),
                    Value::Array(xs) => xs.is_empty(),
                    _ => false,
                };
                // An empty list is blank only where the field takes a list.
                let list = matches!(f.kind, FieldKind::Select { multiple: true, .. });
                let why = match full && f.required && blank && (list || !v.is_array()) {
                    true => Some("is required".to_owned()),
                    false => tachyon_core::validate::option_error(&f.kind, v),
                };
                errors.extend(why.map(|why| format!("{at}: {why}")));
            }
            _ => {}
        }
    }
}

/// Refuses each key of `obj`, a group or row inside the document at `(prefix, path)`, the
/// schema doesn't name or the key can't read, as `read_document` does at the top level.
/// `own` are the keys a row has besides its fields.
pub(super) fn unread(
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
            (false, None | Some(Value::Null)) => errors.push(format!(
                "{} isn't a field of {name} this key can see",
                q(&at)
            )),
            _ => errors.push(format!("the key can't read {}", q(&at))),
        }
    }
}

/// A link by id as the API takes it: `{id: <uuid>}` becomes the bare id, and where the
/// field takes several collections `{relationTo, id}` becomes `{relationTo, value}`.
/// `false` when `v` isn't an object with an `id`, which is left for the caller.
pub(super) fn by_id(v: &mut Value, at: &str, to: &RelationTo, errors: &mut Vec<String>) -> bool {
    let Value::Object(o) = v else { return false };
    let Some(raw) = o.get("id") else { return false };
    let Some(id) = raw.as_str().and_then(as_id) else {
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
pub(super) fn link(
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
    if as_id(s).is_some() {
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
/// the API takes it. Any other path is a local file, left for push to upload.
pub(super) fn media(
    v: &mut Value,
    at: &str,
    to: &RelationTo,
    locals: &mut Vec<Local>,
    errors: &mut Vec<String>,
) {
    if by_id(v, at, to, errors) {
        return;
    }
    let Value::String(s) = v else { return };
    if as_id(s).is_some() {
        return;
    }
    let Some(rest) = s.strip_prefix("media:") else {
        return errors.push(if richtext::is_url(s) || s.starts_with('/') {
            format!(
                "{at}: {} isn't an upload: write media:<id>, {{id: …}} or a path beside this file",
                q(s)
            )
        } else {
            return locals.push(Local {
                at: at.to_owned(),
                place: at.to_owned(),
                path: s.clone(),
                alt: String::new(),
                spot: Spot::Field(to.is_polymorphic()),
                targets: to.targets().into_iter().map(str::to_owned).collect(),
                rich: None,
            });
        });
    };
    let (collection, id) = match rest.split_once('/') {
        Some((c, id)) => (Some(c), id),
        None => (None, rest),
    };
    let Some(id) = as_id(id) else {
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

/// JSON whose objects may not repeat a key, at any depth: serde_json keeps the last one,
/// and a reviewer reads the first (spec D4 refuses them in YAML for the same reason).
pub(super) struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(StrictVisitor).map(Strict)
    }
}

pub(super) struct StrictVisitor;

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
/// links by slug become `SlugRef`s, its local images and relative links `Local`s; the value
/// itself stays Markdown.
pub(super) fn markdown(
    at: &str,
    kind: &FieldKind,
    src: &str,
    first: Option<usize>,
    (refs, locals): (&mut Vec<SlugRef>, &mut Vec<Local>),
    errors: &mut Vec<String>,
) {
    let place = |line: u64| match first {
        Some(f) => format!("{at}: line {}", f + line as usize - 1),
        None => format!("{at}: line {line} of its value"),
    };
    match richtext::from_markdown_with_files(src, kind) {
        Ok(mut doc) => {
            richtext::slug_refs_mut(&mut doc, kind, &mut |_, r| {
                refs.push(SlugRef {
                    at: at.into(),
                    collection: r["relationTo"].as_str().unwrap_or_default().into(),
                    slug: r["slug"].as_str().unwrap_or_default().into(),
                    line: first
                        .zip(r["line"].as_u64())
                        .map(|(f, l)| f + l as usize - 1),
                    rich: true,
                })
            });
            let targets: Vec<String> = (kind.upload_targets().into_iter())
                .map(str::to_owned)
                .collect();
            richtext::local_files_mut(&mut doc, kind, &mut |_, file| {
                let text = |k: &str| file.get(k).and_then(Value::as_str).unwrap_or_default();
                let span = |i: usize| file["span"][i].as_u64().unwrap_or_default() as usize;
                locals.push(Local {
                    at: at.into(),
                    place: place(file["line"].as_u64().unwrap_or(1)),
                    path: text("path").into(),
                    alt: text("alt").into(),
                    spot: match file.get("directive") == Some(&Value::Bool(true)) {
                        true => Spot::Directive(span(0)..span(1)),
                        false => Spot::Image(span(0)..span(1)),
                    },
                    targets: targets.clone(),
                    rich: Some((kind.clone(), first)),
                });
            });
            for (href, line) in richtext::local_links(&doc, kind) {
                locals.push(Local {
                    at: at.into(),
                    place: place(line),
                    path: href,
                    alt: String::new(),
                    spot: Spot::Link,
                    targets: Vec::new(),
                    rich: Some((kind.clone(), first)),
                });
            }
        }
        Err(found) => errors.extend(found.into_iter().map(|e| {
            // A block's or an upload's own field is named, as the server's 422 names it.
            let field = (e.path.rsplit_once("attrs.fields."))
                .map(|(_, f)| format!("{f}: "))
                .unwrap_or_default();
            let lined = e
                .message
                .strip_prefix("line ")
                .and_then(|rest| rest.split_once(": "))
                .and_then(|(n, m)| Some((n.parse::<usize>().ok()?, format!("{field}{m}"))));
            match (lined, first) {
                (Some((n, m)), Some(f)) => format!("{at}: line {}: {m}", f + n - 1),
                (Some((n, m)), None) => format!("{at}: line {n} of its value: {m}"),
                (None, _) => format!("{at}: {}", e.message),
            }
        })),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::BTreeMap;

    use serde::Deserialize;
    use serde_json::json;
    use tachyon_core::CollectionSchema;

    use super::*;
    use crate::content::Remote;

    const ID: &str = "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f70";

    pub(in crate::content::push) fn remote(schema: Value, access: Value) -> Remote {
        Remote {
            schema: CollectionSchema::deserialize(&schema).unwrap(),
            drafts: false,
            access,
        }
    }

    fn site() -> Site {
        let read = json!({"read": true});
        let mut collections = BTreeMap::new();
        let posts = json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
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
        let vault = json!({"slug": "vault", "versions": {"drafts": true}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "meta", "type": "group", "fields": [
                {"name": "open", "type": "text"},
                {"name": "hidden", "type": "text"},
            ]},
        ]});
        let vault_access = json!({"read": true, "fields": {
            "title": {"read": true, "create": true, "update": true},
            "meta": {"read": true, "create": true, "update": true},
            "meta.open": {"read": true, "create": true, "update": true},
            "meta.hidden": {"read": false, "create": true, "update": true},
        }});
        collections.insert("vault".into(), remote(vault, vault_access));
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
        assert_eq!(
            errors,
            ["`subtitle` isn't a field of posts this key can see"]
        );
        // A field the key's access says it can't read is named as such.
        let errors = fails("notes", "notes/a.md", "---\ntitle: A\nsecret: B\n---\n");
        assert_eq!(errors, ["the key can't read `secret`"]);
        let errors = fails("posts", "posts/a.json", r#"{"_body": "content"}"#);
        assert_eq!(errors, ["`_body` isn't a field of posts this key can see"]);
        let errors = fails("posts", "posts/a.json", r#"{"a\u0007b": 1}"#);
        assert_eq!(
            errors,
            ["`a\u{7}b` isn't a field of posts this key can see"]
        );
        assert_eq!(
            shown(&errors[0]),
            "`a\\u{7}b` isn't a field of posts this key can see"
        );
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
    fn an_id_shaped_name_is_never_the_slug() {
        let file = format!("posts/{ID}.json");
        // Pulled with no slug: matched by `id`, nothing sent for the slug.
        for src in [
            format!(r#"{{"id": "{ID}"}}"#),
            format!(r#"{{"id": "{ID}", "slug": null}}"#),
        ] {
            let input = read("posts", &file, &src).unwrap();
            assert_eq!((&input.slug, input.slug_from_name), (&None, false), "{src}");
            let sent = src.contains("null").then_some(&Value::Null);
            assert_eq!(input.fields.get("slug"), sent, "{src}");
        }
        // Its slug field wins.
        let src = format!(r#"{{"id": "{ID}", "slug": "con"}}"#);
        assert_eq!(
            read("posts", &file, &src).unwrap().slug.as_deref(),
            Some("con")
        );
        // With no `id` either, nothing could find it again.
        assert_eq!(
            fails("posts", &file, "{}"),
            [format!("`{ID}` is an id, not a slug; set slug: or id:")]
        );
    }

    #[test]
    fn only_the_hyphenated_form_is_an_id_shaped_name() {
        // The same digits run together are a slug, as pull's ids are only ever hyphenated.
        let plain = ID.replace('-', "");
        let input = read("posts", &format!("posts/{plain}.md"), "").unwrap();
        assert_eq!(input.slug.as_deref(), Some(plain.as_str()));
        assert!(input.slug_from_name);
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
        // A local path is left for push to upload.
        let input = read("posts", "posts/a.md", "---\ncover: ./img/c.png\n---\n").unwrap();
        assert_eq!(input.fields["cover"], "./img/c.png");
        assert_eq!(
            (input.locals[0].at.as_str(), input.locals[0].path.as_str()),
            ("cover", "./img/c.png")
        );
        assert_eq!(input.locals[0].spot, Spot::Field(false));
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

    /// `_published` is read as the top level is: every key checked at any depth, values
    /// read by their fields; links by id only, as pull writes them.
    #[test]
    fn published_is_checked_like_the_top_level() {
        let src = format!(
            r#"{{"title": "Hi", "_published": {{"title": "Old", "cover": "media:{ID}"}}}}"#
        );
        let input = read("posts", "posts/a.json", &src).unwrap();
        assert_eq!(
            input.published,
            Some(
                json!({"title": "Old", "cover": ID})
                    .as_object()
                    .unwrap()
                    .clone()
            )
        );

        let src = r#"{"_published": {"id": "x", "seo": {"nope": 1}, "sections": [{"text": "a", "bad": 2}], "author": "ann"}}"#;
        assert_eq!(
            fails("posts", "posts/a.json", src),
            [
                "`_published.id` isn't a field of posts this key can see",
                "`_published.seo.nope` isn't a field of posts this key can see",
                "`_published.sections.0.bad` isn't a field of posts this key can see",
                "`_published.author`: `_published` links by id, as pull writes it",
            ]
        );
        // A field the key can't read is refused inside a group too.
        let src = r#"{"_published": {"meta": {"open": "o", "hidden": "h"}}}"#;
        assert_eq!(
            fails("vault", "vault/a.json", src),
            ["the key can't read `_published.meta.hidden`"]
        );
        assert_eq!(
            fails(
                "notes",
                "notes/a.json",
                r#"{"_published": {"secret": "s"}}"#
            ),
            [
                "`_published`: notes has no drafts",
                "the key can't read `_published.secret`"
            ]
        );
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
        assert_eq!(
            errors,
            ["`_published` isn't a field of posts this key can see"]
        );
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

    /// A value the schema's options don't list fails before any request, dry run or not,
    /// in the server's words; a null clears it, and nested ones are checked too.
    #[test]
    fn select_and_radio_values_are_checked_against_their_options() {
        let features = json!({"slug": "features", "fields": [
            {"name": "stage", "type": "select", "options": ["today", "headed"]},
            {"name": "tags", "type": "select", "multiple": true,
                "options": [{"label": "A", "value": "a"}, "b"]},
            {"name": "tone", "type": "radio", "options": ["warm", "cool"]},
            {"name": "rows", "type": "array", "fields": [
                {"name": "stage", "type": "select", "options": ["today"]},
            ]},
        ]});
        let site = Site {
            collections: BTreeMap::from([(
                "features".to_owned(),
                remote(features, json!({"read": true})),
            )]),
            globals: BTreeMap::new(),
            allow_id_on_create: false,
        };
        let read = |src: &str| read_document(&site, "features", Path::new("features/a.md"), src);
        let ok = "---\nstage: headed\ntags: [a, b]\ntone: null\nrows:\n  - stage: today\n---\n";
        assert!(read(ok).is_ok(), "{:?}", read(ok));
        let bad = "---\nstage: soon\ntags: [a, c]\ntone: 3\nrows:\n  - stage: later\n---\n";
        assert_eq!(
            read(bad).unwrap_err(),
            [
                "stage: expected one of: today, headed",
                "tags: expected a list of: a, b",
                "tone: expected one of: warm, cool",
                "rows.0.stage: expected one of: today",
            ]
        );
    }

    /// The reader's option check is the server's: each file fails with the very errors a
    /// write of the same values gets back, a required blank too, in a collection without
    /// drafts (where `required` holds) and with them (where it doesn't).
    #[test]
    fn option_errors_are_the_servers() {
        for drafts in [false, true] {
            let schema = json!({"slug": "features", "versions": {"drafts": drafts}, "fields": [
                {"name": "stage", "type": "select", "required": true, "options": ["today", "headed"]},
                {"name": "tags", "type": "select", "multiple": true, "required": true, "options": ["a"]},
                {"name": "tone", "type": "radio", "options": ["warm"]},
            ]});
            let remote = remote(schema, json!({"read": true}));
            let fields = remote.schema.data().to_vec();
            let site = Site {
                collections: BTreeMap::from([("features".to_owned(), remote)]),
                globals: BTreeMap::new(),
                allow_id_on_create: false,
            };
            let mode = match drafts {
                true => tachyon_core::validate::Mode::Draft,
                false => tachyon_core::validate::Mode::Full,
            };
            for doc in [
                json!({"stage": "", "tags": [], "tone": "cold"}),
                json!({"stage": " ", "tags": ["b"], "tone": 3}),
                json!({"stage": "soon", "tags": "a", "tone": ""}),
                json!({"stage": "today", "tags": ["a"], "tone": "warm"}),
            ] {
                let src = serde_json::to_string(&doc).unwrap();
                let file = Path::new("features/a.json");
                let mine = read_document(&site, "features", file, &src)
                    .err()
                    .unwrap_or_default();
                let theirs =
                    tachyon_core::validate::validate_document_in(mode, &fields, &doc, None);
                let theirs: Vec<String> = (theirs.err().unwrap_or_default().into_iter())
                    .map(|e| format!("{}: {}", e.path, e.message))
                    .collect();
                assert_eq!(mine, theirs, "drafts {drafts}: {doc}");
            }
        }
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
                "`layout.0.blockName` isn't a field of cards this key can see",
                "`meta.titel` isn't a field of cards this key can see",
                "`rows.1.txet` isn't a field of cards this key can see",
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
        assert_eq!(
            errors,
            ["`seo.titel` isn't a field of posts this key can see"]
        );
    }
}
