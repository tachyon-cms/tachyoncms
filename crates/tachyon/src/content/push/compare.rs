//! Comparing a file with the document it would replace (spec D6).

use super::*;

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
pub(super) fn local_markdown(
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
pub(super) fn same(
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
pub(super) fn same_fields(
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
pub(super) const NORMAL: richtext::RenderCtx<'static> = richtext::RenderCtx {
    link_url: &no_answer,
    title: &no_answer,
    slug: &no_answer,
    upload: &upload_by_id,
};

pub(super) fn no_answer(_: &str, _: &Value) -> Option<String> {
    None
}

pub(super) fn upload_by_id(to: &str, id: &Value) -> Option<richtext::UploadView> {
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

/// The paths (`meta.b`) where `published` laid over `draft` differs from it laid over
/// `live`, as the server's PATCH merges: a group's subfields `published` leaves out keep the
/// draft's value, and would go live with a restore. Computed fields, which the merge passes
/// over, are passed over here too.
pub(super) fn left_out(
    fields: &[Field],
    published: &Map<String, Value>,
    draft: &Map<String, Value>,
    live: Option<&Map<String, Value>>,
) -> Vec<String> {
    let body = Value::Object(published.clone());
    let restored = tachyon_core::merged(fields, &body, Some(draft));
    let meant = tachyon_core::merged(fields, &body, live);
    let mut out = Vec::new();
    for k in published.keys() {
        paths(&data_fields(fields), k, k, (&restored, &meant), &mut out);
    }
    out
}

/// `only` as a publish's `onlyFields` sends it: a group `input` names without all of its
/// subfields (at any depth) goes as the paths of those it sets (`seo.title`), so the server
/// judges the ones it leaves out against the published copy, under the document's lock.
pub(super) fn only_paths(
    fields: &[Field],
    input: &Map<String, Value>,
    only: &[String],
) -> Vec<String> {
    fn expand(
        fields: &[Field],
        input: &Map<String, Value>,
        k: &str,
        at: String,
        out: &mut Vec<String>,
    ) {
        let f = fields.iter().find(|f| f.name == k);
        match (f, input.get(k)) {
            (Some(f), Some(Value::Object(i))) if partial(std::slice::from_ref(f), input) => {
                let FieldKind::Group { fields } = &f.kind else {
                    unreachable!("only a group is partial");
                };
                let subs = data_fields(fields);
                for s in i.keys() {
                    expand(&subs, i, s, join(&at, s), out);
                }
            }
            _ => out.push(at),
        }
    }
    let fields = data_fields(fields);
    let mut out = Vec::new();
    for k in only {
        expand(&fields, input, k, k.clone(), &mut out);
    }
    out
}

/// Whether `input` names a group (at any depth) without all of its subfields: the draft's
/// value of one it leaves out, set or cleared, would be published under the file's name, so
/// it must be compared with the published copy.
fn partial(fields: &[Field], input: &Map<String, Value>) -> bool {
    data_fields(fields).iter().any(|f| {
        let (FieldKind::Group { fields }, Some(Value::Object(i))) = (&f.kind, input.get(&f.name))
        else {
            return false;
        };
        let subs = data_fields(fields);
        subs.iter().any(|s| !i.contains_key(&s.name)) || partial(fields, i)
    })
}

/// Where field `k` of `a` and `b` differs, at `at`: inside a group, each subfield's path.
fn paths(
    fields: &[Field],
    k: &str,
    at: &str,
    (a, b): (&Map<String, Value>, &Map<String, Value>),
    out: &mut Vec<String>,
) {
    let Some(f) = fields.iter().find(|f| f.name == k).filter(|f| !f.computed) else {
        return;
    };
    let x = a.get(k).unwrap_or(&Value::Null);
    let empty = Map::new();
    match (&f.kind, x, b.get(k)) {
        (FieldKind::Group { fields }, Value::Object(x), y @ (Some(Value::Object(_)) | None)) => {
            let y = y.and_then(Value::as_object).unwrap_or(&empty);
            let keys: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
            for s in keys {
                paths(&data_fields(fields), s, &join(at, s), (x, y), out);
            }
        }
        // Nothing live to compare with: judged as the server's publish compare judges it,
        // against the field's default, or untouched when it's empty (`publish::changes`).
        (_, _, None) => {
            let draft = Map::from_iter([(k.to_owned(), x.clone())]);
            if !publish::changes(std::slice::from_ref(f), &draft, None, None).is_empty() {
                out.push(at.to_owned());
            }
        }
        (_, _, Some(y)) if !publish::same(x, y) => out.push(at.to_owned()),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::json;
    use tachyon_core::CollectionSchema;

    use super::super::read::tests::remote;

    use super::*;

    const A: &str = "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f71";

    #[test]
    fn only_paths_spell_out_a_group_the_file_sets_part_of() {
        let fields: Vec<Field> = serde_json::from_value(json!([
            {"name": "title", "type": "text"},
            {"name": "seo", "type": "group", "fields": [
                {"name": "title", "type": "text"},
                {"name": "image", "type": "text"},
                {"name": "og", "type": "group", "fields": [
                    {"name": "a", "type": "text"},
                    {"name": "b", "type": "text"}
                ]}
            ]},
            {"name": "full", "type": "group", "fields": [{"name": "x", "type": "text"}]}
        ]))
        .unwrap();
        let input = |v: Value| v.as_object().unwrap().clone();
        let only = |i: &Map<String, Value>| i.keys().cloned().collect::<Vec<_>>();
        let i = input(json!({"title": "T", "full": {"x": 1}, "seo": {"title": "S"}}));
        let mut got = only_paths(&fields, &i, &only(&i));
        got.sort();
        assert_eq!(got, ["full", "seo.title", "title"]);
        // Whole at one level, part of one deeper.
        let i = input(json!({"seo": {"title": "S", "image": "I", "og": {"a": "A"}}}));
        let mut got = only_paths(&fields, &i, &only(&i));
        got.sort();
        assert_eq!(got, ["seo.image", "seo.og.a", "seo.title"]);
        let i = input(json!({"seo": {"title": "S", "image": "I", "og": {"a": "A", "b": "B"}}}));
        assert_eq!(only_paths(&fields, &i, &only(&i)), ["seo"]);
        // Names the file doesn't set (an upload's server-set fields) pass as they are.
        assert_eq!(only_paths(&fields, &i, &["filename".into()]), ["filename"]);
    }

    #[test]
    fn with_nothing_live_a_left_out_subfield_is_judged_against_its_default() {
        let schema: CollectionSchema = serde_json::from_value(json!({"slug": "posts", "fields": [
            {"name": "seo", "type": "group", "fields": [
                {"name": "title", "type": "text"},
                {"name": "robots", "type": "text", "default": "index"}
            ]}
        ]}))
        .unwrap();
        let obj = |v: Value| v.as_object().unwrap().clone();
        let published = obj(json!({"seo": {"title": "S"}}));
        // Never published: the default the server filled in isn't a change.
        let defaulted = obj(json!({"seo": {"title": "x", "robots": "index"}}));
        assert!(left_out(&schema.fields, &published, &defaulted, None).is_empty());
        let edited = obj(json!({"seo": {"title": "x", "robots": "noindex"}}));
        assert_eq!(
            left_out(&schema.fields, &published, &edited, None),
            ["seo.robots"]
        );
        // A live copy whose group holds no value for it: the default stands in there too.
        let live = obj(json!({"seo": {"title": "y"}}));
        assert!(left_out(&schema.fields, &published, &defaulted, Some(&live)).is_empty());
        // An explicit null is a value, and the default is a change from it.
        let cleared = obj(json!({"seo": {"title": "y", "robots": null}}));
        assert_eq!(
            left_out(&schema.fields, &published, &defaulted, Some(&cleared)),
            ["seo.robots"]
        );
    }

    #[test]
    fn left_out_names_group_subfields_and_passes_over_computed_ones() {
        let mut schema = schema();
        let obj = |v: Value| v.as_object().unwrap().clone();
        let published = obj(json!({"title": "T", "seo": {"title": "S"}}));
        let draft = obj(json!({"title": "D", "seo": {"title": "x", "summary": "edited"}}));
        let live = obj(json!({"title": "L", "seo": {"title": "y", "summary": "old"}}));
        assert_eq!(
            left_out(&schema.fields, &published, &draft, Some(&live)),
            ["seo.summary"]
        );
        // Nothing live: every subfield the draft holds that `published` doesn't name.
        assert_eq!(
            left_out(&schema.fields, &published, &draft, None),
            ["seo.summary"]
        );
        // Nothing live: an empty subfield is untouched, as the server judges it.
        let blank = obj(json!({"seo": {"title": "x", "summary": ""}}));
        assert!(left_out(&schema.fields, &published, &blank, None).is_empty());
        let same = obj(json!({"title": "L", "seo": {"title": "y", "summary": "edited"}}));
        assert!(left_out(&schema.fields, &published, &draft, Some(&same)).is_empty());
        // A computed field isn't stored by the merge, so it never differs.
        let title = schema
            .fields
            .iter_mut()
            .find(|f| f.name == "title")
            .unwrap();
        title.computed = true;
        let published = obj(json!({"title": "T"}));
        assert!(left_out(&schema.fields, &published, &draft, Some(&live)).is_empty());
    }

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
            Err(vec![
                "`rows.1.secret` isn't a field of posts this key can see".into()
            ])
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
        let row =
            |body: &str, at: &str| json!({"rows": [{"text": "a", "body": file(body), "at": at}]});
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
