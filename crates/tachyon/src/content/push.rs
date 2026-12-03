//! Push: one local file read into the fields a document is written with (spec D4).

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use tachyon_core::schema::{Field, FieldKind, RelationTo, data_fields};
use tachyon_core::{is_slug, richtext, slugify};
use uuid::Uuid;

use super::{Site, front_matter};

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
    /// The line of the file it's on, for a link inside rich text.
    pub line: Option<usize>,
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

const LOCAL_FILES: &str = "local files are uploaded from step 10 on";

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
    let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let ext = file.extension().and_then(|s| s.to_str()).unwrap_or("");
    let global = collection == "globals";
    let (remote, name) = if global {
        (site.globals.get(stem), stem)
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
            Ok(Value::Object(map)) => (map.into_iter().collect(), "", 1),
            Ok(_) => return Err(vec!["a .json document is one object".into()]),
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
            "id" => match v.as_str().and_then(|s| Uuid::try_parse(s).ok()) {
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
            _ => errors.push(format!("{} isn't a field of {name}", q(&k))),
        }
    }

    walk(
        remote.schema.data(),
        &mut input.fields,
        "",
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
                    p.escape_debug()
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
                    body_line,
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
            Some(v) => {
                let s = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
                let fix = slugify(&s);
                errors.push(match fix.is_empty() {
                    true => format!("{} isn't a slug", q(&s)),
                    false => format!("{} isn't a slug; try {fix}", q(&s)),
                });
            }
            None if is_slug(stem) => {
                input.slug = Some(stem.into());
                input.slug_from_name = true;
                input.fields.insert(field.name.clone(), stem.into());
            }
            None => {
                let fix = slugify(stem);
                let rename = match fix.is_empty() || fix == stem {
                    true => "rename the file".into(),
                    false => format!("rename the file to {fix}.{ext}"),
                };
                errors.push(format!(
                    "{} isn't a slug; {rename} or set {}:",
                    q(stem),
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

/// `s` in backticks, with control characters escaped: it comes from the file. Accents
/// stay as written, so `café` reads as the name it is.
fn q(s: &str) -> String {
    let shown: String = s
        .chars()
        .map(|c| match c.is_control() {
            true => c.escape_debug().to_string(),
            false => c.to_string(),
        })
        .collect();
    format!("`{shown}`")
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
fn walk(
    fields: &[Field],
    obj: &mut Map<String, Value>,
    prefix: &str,
    refs: &mut Vec<SlugRef>,
    errors: &mut Vec<String>,
) {
    for f in data_fields(fields).iter() {
        let Some(v) = obj.get_mut(&f.name) else {
            continue;
        };
        let at = join(prefix, &f.name);
        match (&f.kind, v) {
            (FieldKind::Group { fields }, Value::Object(inner)) => {
                walk(fields, inner, &at, refs, errors)
            }
            (kind @ (FieldKind::Array { .. } | FieldKind::Blocks { .. }), Value::Array(rows)) => {
                for (i, row) in rows.iter_mut().enumerate() {
                    let Value::Object(inner) = row else { continue };
                    let fields = match kind {
                        FieldKind::Array { fields, .. } => fields.as_slice(),
                        _ => inner
                            .get("blockType")
                            .and_then(Value::as_str)
                            .and_then(|b| kind.block(b))
                            .map_or(&[][..], |b| b.fields.as_slice()),
                    };
                    walk(fields, inner, &format!("{at}.{i}"), refs, errors);
                }
            }
            (FieldKind::RichText { .. }, v @ Value::String(_)) => {
                let src = v.as_str().unwrap_or_default();
                markdown(&at, &f.kind, src, 1, refs, errors);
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

/// A relationship value: a slug (`ann`, `authors/ann`) becomes a `SlugRef`; an id, as a
/// string or `{id: …}`, stays as it is.
fn link(
    v: &mut Value,
    at: String,
    to: &RelationTo,
    refs: &mut Vec<SlugRef>,
    errors: &mut Vec<String>,
) {
    let Value::String(s) = v else { return };
    // shortcut: a slug shaped like a UUID reads as an id; pull writes such links as {id}
    if Uuid::try_parse(s).is_ok() {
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
    });
}

/// An upload value: `media:<id>` or `media:<collection>/<id>` becomes the id (a link, where
/// the field takes several collections); an id, as a string or `{id: …}`, stays.
fn media(v: &mut Value, at: &str, to: &RelationTo, errors: &mut Vec<String>) {
    let Value::String(s) = v else { return };
    if Uuid::try_parse(s).is_ok() {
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
    let Ok(id) = Uuid::try_parse(id) else {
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

/// Reads `src`, the Markdown of the rich text field at `at` starting on line `first` of
/// the file, as the server would, so its errors come before any request, on the file's
/// lines. Its links by slug become `SlugRef`s; the value itself stays Markdown.
fn markdown(
    at: &str,
    kind: &FieldKind,
    src: &str,
    first: usize,
    refs: &mut Vec<SlugRef>,
    errors: &mut Vec<String>,
) {
    let shift = |line: usize| line + first - 1;
    match richtext::from_markdown(src, kind) {
        Ok(mut doc) => richtext::slug_refs_mut(&mut doc, kind, &mut |_, r| {
            refs.push(SlugRef {
                at: at.into(),
                collection: r["relationTo"].as_str().unwrap_or_default().into(),
                slug: r["slug"].as_str().unwrap_or_default().into(),
                line: r["line"].as_u64().map(|l| shift(l as usize)),
            })
        }),
        Err(found) => errors.extend(found.into_iter().map(|e| {
            let lined = e
                .message
                .strip_prefix("line ")
                .and_then(|rest| rest.split_once(": "))
                .and_then(|(n, m)| Some((n.parse::<usize>().ok()?, m)));
            match lined {
                Some((n, m)) => format!("{at}: line {}: {m}", shift(n)),
                None => format!("{at}: {}", e.message),
            }
        })),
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
            {"name": "seo", "type": "group", "fields": [{"name": "summary", "type": "richText"}]},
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
    fn unknown_keys_fail_before_any_request() {
        let errors = fails("posts", "posts/a.md", "---\ntitle: A\nsubtitle: B\n---\n");
        assert_eq!(errors, ["`subtitle` isn't a field of posts"]);
        // A field the key's access says it can't read is unknown too.
        let errors = fails("notes", "notes/a.md", "---\ntitle: A\nsecret: B\n---\n");
        assert_eq!(errors, ["`secret` isn't a field of notes"]);
        let errors = fails("posts", "posts/a.json", r#"{"_body": "content"}"#);
        assert_eq!(errors, ["`_body` isn't a field of posts"]);
        let errors = fails("posts", "posts/a.json", r#"{"a\u0007b": 1}"#);
        assert_eq!(errors, ["`a\\u{7}b` isn't a field of posts"]);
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
            // decomposed, as macOS may spell it: the combining accent isn't a letter
            (
                "posts/cafe\u{301}.md",
                "`cafe\u{301}` isn't a slug; rename the file to cafe.md or set slug:",
            ),
            (
                "posts/!!.md",
                "`!!` isn't a slug; rename the file or set slug:",
            ),
        ] {
            let src = if file.ends_with(".json") { "{}" } else { "" };
            assert_eq!(fails("posts", file, src), [needs], "{file}");
        }
        // Composed, it's a slug as it is: slugify keeps letters beyond ASCII.
        let input = read("posts", "posts/caf\u{e9}.md", "").unwrap();
        assert_eq!(input.slug.as_deref(), Some("caf\u{e9}"));
        let errors = fails("posts", "posts/a.md", "---\nslug: Hello\n---\n");
        assert_eq!(errors, ["`Hello` isn't a slug; try hello"]);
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
            ["`_body` names title, which isn't a rich text field of pages"]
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
        assert_eq!(input.fields["related"], json!(["intro", {"id": ID}]));
        assert_eq!(input.fields["cover"], ID);
        let input = read("posts", "posts/a.md", "---\nauthor: ann\n---\n").unwrap();
        assert_eq!(input.refs, [slug_ref("author", "authors", "ann")]);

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
            (
                "cover: ./img/cover.png",
                "cover: local files are uploaded from step 10 on",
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
            }]
        );
        // The body stays Markdown: the server resolves its links.
        assert_eq!(
            input.fields["content"]["value"],
            "See\n[intro](doc:posts/intro).\n"
        );
    }
}
