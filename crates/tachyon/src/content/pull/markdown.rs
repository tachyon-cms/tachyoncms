//! `--markdown`: a document written as Markdown only where push reads every field of it
//! back as stored (spec D10, M13).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use tachyon_core::CollectionSchema;
use tachyon_core::richtext::{self, RenderCtx, UploadView};
use tachyon_core::schema::{Field, FieldKind, RelationTo, data_fields};
use uuid::Uuid;

use super::{BUDGET, hold, input, published_copy, weight};
use crate::client::{self, Client, Fatal};
use crate::content::front_matter;
use crate::content::out::shown;
use crate::content::push::{
    self, MAX_IN, MAX_URL, Spot, Status, Why, page, read_document, value_at,
};
use crate::content::{Site, as_id, files};

/// What pull knows of the documents the pulled ones link to, gathered by [`Known::lookup`]
/// over the whole run: each linked document is asked for once.
#[derive(Default)]
pub struct Known {
    /// Each document's slug, by collection and id, where push's own slug lookup finds
    /// that document and no other by it.
    slugs: HashMap<(String, Uuid), String>,
    /// The same, the other way round.
    ids: HashMap<(String, String), Uuid>,
    /// Each upload document the key reads, by collection and id.
    uploads: HashMap<(String, Uuid), UploadView>,
    /// Every id asked for, by collection.
    asked: HashSet<(String, Uuid)>,
    /// The slug each linked document was found with, by collection.
    found: HashMap<(String, Uuid), String>,
    /// What push's slug lookup found each slug to name: one id, or none to link by.
    pushed: HashMap<(String, String), Option<Uuid>>,
    /// What each collection's answers weigh, against the budget.
    held: HashMap<String, usize>,
    /// Collections whose lookup failed, with why: asked no more this run.
    broken: BTreeMap<String, String>,
    /// Each upload pulled this run with its file, by collection and id: its file under
    /// `dir`, which a `.md` names by its path (spec D10).
    files: HashMap<(String, Uuid), PathBuf>,
    /// The same, the other way round.
    by_file: HashMap<PathBuf, (String, Uuid)>,
    /// The folder pulled into.
    dir: PathBuf,
}

/// The top-level rich text field of `schema` whose value `draft`'s body holds, and whether
/// it has others, so the file must name it with `_body`: its only one, or the first that
/// holds something. `None` with none.
fn body_field<'s>(
    schema: &'s CollectionSchema,
    draft: &Map<String, Value>,
) -> Option<(&'s Field, bool)> {
    let rich: Vec<&Field> = (schema.data().iter())
        .filter(|f| matches!(f.kind, FieldKind::RichText { .. }))
        .collect();
    let held = |f: &&&Field| draft.get(&f.name).is_some_and(Value::is_object);
    let body = rich.iter().find(held).or(rich.first())?;
    Some((body, rich.len() > 1))
}

/// Whether documents of `schema` may be written as Markdown at all: it has a rich text
/// field for a body.
pub fn takes_markdown(schema: &CollectionSchema) -> bool {
    (schema.data().iter()).any(|f| matches!(f.kind, FieldKind::RichText { .. }))
}

/// `f(field, value, path)` on every value in `v` that isn't a group or rows, at any depth,
/// by `fields`.
fn each_field(
    fields: &[Field],
    v: &mut Value,
    at: &str,
    f: &mut dyn FnMut(&Field, &mut Value, &str),
) {
    let Value::Object(o) = v else { return };
    for field in data_fields(fields).iter() {
        let Some(v) = o.get_mut(&field.name) else {
            continue;
        };
        let at = match at {
            "" => field.name.clone(),
            at => format!("{at}.{}", field.name),
        };
        match (&field.kind, v) {
            (FieldKind::Group { fields }, g) => each_field(fields, g, &at, f),
            (FieldKind::Array { fields, .. }, Value::Array(rows)) => {
                for (i, row) in rows.iter_mut().enumerate() {
                    each_field(fields, row, &format!("{at}.{i}"), f);
                }
            }
            (kind @ FieldKind::Blocks { .. }, Value::Array(rows)) => {
                for (i, row) in rows.iter_mut().enumerate() {
                    let b = row.get("blockType").and_then(Value::as_str);
                    if let Some(b) = b.and_then(|b| kind.block(b)) {
                        each_field(&b.fields, row, &format!("{at}.{i}"), f);
                    }
                }
            }
            (_, v) => f(field, v, &at),
        }
    }
}

/// A relationship or upload value's links, one per item of a `hasMany` list.
fn items(v: &mut Value, has_many: bool) -> Vec<&mut Value> {
    if has_many && let Value::Array(items) = v {
        return items.iter_mut().collect();
    }
    vec![v]
}

/// The collection and id a stored link names: an id where the field links one collection,
/// else `{relationTo, value}`.
fn target(v: &Value, to: &RelationTo) -> Option<(String, Uuid)> {
    match (v, to) {
        (Value::String(id), RelationTo::One(c)) => Some((c.clone(), as_id(id)?)),
        (Value::Object(o), _) => Some((
            o.get("relationTo")?.as_str()?.to_owned(),
            as_id(o.get("value")?.as_str()?)?,
        )),
        _ => None,
    }
}

/// Every `{relationTo, value}` inside rich text `v`: its links, relationships and uploads.
fn rich_links(v: &Value, out: &mut Vec<(String, Uuid)>) {
    match v {
        Value::Object(o) => {
            if let (Some(Value::String(c)), Some(Value::String(id))) =
                (o.get("relationTo"), o.get("value"))
                && let Some(id) = as_id(id)
            {
                out.push((c.clone(), id));
            }
            o.values().for_each(|v| rich_links(v, out));
        }
        Value::Array(a) => a.iter().for_each(|v| rich_links(v, out)),
        _ => {}
    }
}

/// The documents `docs`, of `schema`, link to: ids by collection.
pub fn wanted<'a>(
    schema: &CollectionSchema,
    docs: impl Iterator<Item = &'a Map<String, Value>>,
) -> BTreeMap<String, BTreeSet<Uuid>> {
    let mut found = Vec::new();
    for d in docs {
        let mut d = Value::Object(d.clone());
        each_field(schema.data(), &mut d, "", &mut |f, v, _| match &f.kind {
            FieldKind::RichText { .. } => rich_links(v, &mut found),
            FieldKind::Relationship {
                relation_to,
                has_many,
                ..
            }
            | FieldKind::Upload {
                relation_to,
                has_many,
                ..
            } => found.extend(
                items(v, *has_many)
                    .into_iter()
                    .filter_map(|v| target(v, relation_to)),
            ),
            _ => {}
        });
    }
    let mut out: BTreeMap<String, BTreeSet<Uuid>> = BTreeMap::new();
    for (c, id) in found {
        out.entry(c).or_default().insert(id);
    }
    out
}

impl Known {
    /// Notes upload `id` of `collection` as pulled this run to `file`, under `dir`.
    pub fn pulled(&mut self, dir: &Path, collection: &str, id: Uuid, file: &Path) {
        self.dir = dir.to_owned();
        self.files
            .insert((collection.to_owned(), id), file.to_owned());
        (self.by_file).insert(file.to_owned(), (collection.to_owned(), id));
    }

    /// The path a file in folder `from` names upload `id` of `collection` by, when it was
    /// pulled this run: `../media/card.png`. Pull's names need no escaping (`upload_name`).
    fn path(&self, from: &Path, collection: &str, id: Uuid) -> Option<String> {
        let file = self.files.get(&(collection.to_owned(), id))?;
        let up = "../".repeat(from.components().count());
        Some(format!("{up}{}", file.display()))
    }

    /// The upload a file in folder `from` names by `path`, found as push finds it: decoded
    /// where it's a Markdown destination (`markdown`).
    fn named(&self, from: &Path, path: &str, markdown: bool) -> Option<(String, Uuid)> {
        // Nothing pulled: no folder to look in.
        if self.by_file.is_empty() {
            return None;
        }
        let (rel, ..) = files::open_local(&self.dir, from, path, markdown).ok()?;
        self.by_file.get(&rel).cloned()
    }

    /// Markdown `md`, of a rich text field of `kind`, with each image and `::media:`
    /// directive of an upload pulled this run named by its path from folder `from`. Where
    /// the field takes uploads from several collections, push picks the one whose folder
    /// holds the file, as it's pulled.
    fn with_paths(&self, md: String, kind: &FieldKind, from: &Path) -> String {
        let targets = kind.upload_targets();
        let path = |dest: &str| {
            (dest.split_once('/'))
                .filter(|(c, _)| targets.contains(c))
                .and_then(|(c, id)| self.path(from, c, as_id(id)?))
        };
        // An image's destination, `![alt](media:<c>/<id>)`, becomes the path...
        let (mut out, mut rest) = (String::with_capacity(md.len()), md.as_str());
        while let Some(i) = rest.find("](media:") {
            let (head, tail) = rest.split_at(i + 2);
            out.push_str(head);
            let end = tail.find(')').unwrap_or(tail.len());
            let dest = &tail[..end];
            let found = dest.strip_prefix("media:").and_then(path);
            out.push_str(found.as_deref().unwrap_or(dest));
            rest = &tail[end..];
        }
        out.push_str(rest);
        // ...and a directive's, `::media:<c>/<id>{…}`, keeps `::media:` before it. Not
        // `:::media:`, which holds text and so can't name a local file.
        let (mut done, mut rest) = (String::with_capacity(out.len()), out.as_str());
        while let Some(i) = rest.find("::media:") {
            let after_colon = i > 0 && rest.as_bytes()[i - 1] == b':';
            let (head, tail) = rest.split_at(i + "::media:".len());
            done.push_str(head);
            let end = tail.find(['{', '\n']).unwrap_or(tail.len());
            let dest = &tail[..end];
            let found = (!after_colon).then(|| path(dest)).flatten();
            done.push_str(found.as_deref().unwrap_or(dest));
            rest = &tail[end..];
        }
        done.push_str(rest);
        done
    }

    /// Finds the slug of each document in `wanted` not asked for yet, and how each upload
    /// shows, from `where[id][in]` lists as long as fit in 4 KB of URL (spec M8): drafts
    /// first where the key reads them, then published copies for the rest. Each slug is
    /// then looked up as push looks it up, and kept only where push finds that document and
    /// no other by it. A collection that can't be read is said once, and its documents
    /// are linked by id. A collection's answers, this run, weigh no more than pull holds
    /// for one collection.
    pub async fn lookup(
        &mut self,
        client: &Client,
        site: &Site,
        wanted: BTreeMap<String, BTreeSet<Uuid>>,
    ) -> Result<(), Fatal> {
        self.lookup_within(client, site, wanted, BUDGET).await
    }

    async fn lookup_within(
        &mut self,
        client: &Client,
        site: &Site,
        wanted: BTreeMap<String, BTreeSet<Uuid>>,
        budget: usize,
    ) -> Result<(), Fatal> {
        for (c, ids) in wanted {
            let Some(r) = site.collections.get(&c) else {
                continue;
            };
            let mut left: Vec<Uuid> = (ids.into_iter())
                .filter(|id| self.asked.insert((c.clone(), *id)))
                .collect();
            if left.is_empty() || self.broken.contains_key(&c) {
                continue;
            }
            let slug_field = r.schema.slug_field().map(|f| f.name.as_str());
            let upload = r.schema.upload.is_some();
            if slug_field.is_none() && !upload {
                continue;
            }
            let Ok(seg) = client::segment(&c) else {
                continue;
            };
            let passes: &[&str] = if r.drafts {
                &["&draft=true", ""]
            } else {
                &[""]
            };
            let mut found = HashSet::new();
            let mut slugs = BTreeSet::new();
            let held = self.held.entry(c.clone()).or_default();
            let mut failed = None;
            'passes: for draft in passes {
                let head = format!("api/{seg}?depth=0&limit={MAX_IN}{draft}&where[id][in]=");
                // Room for the ids, with `&page=` and three digits on the end, as push's.
                let room = MAX_URL.saturating_sub(client.base.as_str().len() + head.len() + 9);
                let per = (room / 37).clamp(1, MAX_IN);
                for batch in left.chunks(per) {
                    let ids: Vec<String> = batch.iter().map(Uuid::to_string).collect();
                    let at = format!("{head}{}&page=1", ids.join(","));
                    // One page: a batch is no longer than a page.
                    let docs = match page(client, &at).await {
                        Ok((docs, _)) => docs,
                        Err(Why::Stop(f)) => return Err(f),
                        Err(Why::File(why)) => {
                            failed = Some(why);
                            break 'passes;
                        }
                    };
                    for d in docs {
                        if let Err(Why::File(why)) = hold(held, weight(&d), budget, &c) {
                            failed = Some(why);
                            break 'passes;
                        }
                        let Some(id) = d.get("id").and_then(Value::as_str).and_then(as_id) else {
                            continue;
                        };
                        // Only what was asked: another answer would name what wasn't.
                        if !batch.contains(&id) || !found.insert(id) {
                            continue;
                        }
                        let text = |k: &str| d.get(k).and_then(Value::as_str).map(str::to_owned);
                        if let Some(slug) = slug_field.and_then(text) {
                            slugs.insert(slug.clone());
                            self.found.insert((c.clone(), id), slug);
                        }
                        if upload {
                            let view = UploadView {
                                url: String::new(),
                                width: None,
                                height: None,
                                alt: text("alt"),
                                mime_type: text("mimeType").unwrap_or_default(),
                                filename: text("filename").unwrap_or_default(),
                                srcset: Vec::new(),
                                sources: Vec::new(),
                            };
                            self.uploads.insert((c.clone(), id), view);
                        }
                    }
                }
                left.retain(|id| !found.contains(id));
            }
            // Each slug as push finds it: the ids its lookup gives, or none, too long to ask.
            slugs.retain(|s| !self.pushed.contains_key(&(c.clone(), s.clone())));
            if failed.is_none() && !slugs.is_empty() {
                let asked = slugs.iter().map(String::as_str).collect();
                match push::lookup(client, &c, r, asked).await {
                    Ok((hits, _too_long)) => {
                        let mut by: HashMap<&str, BTreeSet<Option<Uuid>>> = HashMap::new();
                        for (slug, id) in &hits {
                            if let Err(Why::File(why)) =
                                hold(held, slug.len() + id.len(), budget, &c)
                            {
                                failed = Some(why);
                                break;
                            }
                            by.entry(slug).or_default().insert(as_id(id));
                        }
                        // A partial answer could show one id where push finds two.
                        for s in slugs.iter().filter(|_| failed.is_none()) {
                            // Exactly one id, ours or not: settled against ours later.
                            let ids = by.get(s.as_str()).map(|ids| ids.iter().collect::<Vec<_>>());
                            let one = match ids.as_deref() {
                                Some([Some(id)]) => Some(*id),
                                _ => None,
                            };
                            self.pushed.insert((c.clone(), s.clone()), one);
                        }
                    }
                    Err(Why::Stop(f)) => return Err(f),
                    Err(Why::File(why)) => failed = Some(why),
                }
            }
            if let Some(why) = failed {
                let line = format!("{c}: {why}; documents linking to it may be written as JSON");
                eprintln!("! {}", shown(&line));
                self.broken.insert(c, why);
            }
        }
        self.settle();
        Ok(())
    }

    /// Keeps each slug found where push's lookup names that document by it, and nothing
    /// of a collection whose lookup failed.
    fn settle(&mut self) {
        self.slugs.clear();
        self.ids.clear();
        for ((c, id), slug) in &self.found {
            let key = (c.clone(), slug.clone());
            if !self.broken.contains_key(c) && self.pushed.get(&key) == Some(&Some(*id)) {
                self.slugs.insert((c.clone(), *id), slug.clone());
                self.ids.insert(key, *id);
            }
        }
    }
}

/// Document `id` (its working copy `draft`, its published copy `published`) as the `.md`
/// file `rel` of `collection` (`globals` for a global), or why it can't be one: `None`
/// when `schema` has no rich text field for a body, which isn't a loss. Front matter
/// holds `id`, `_status`, `_body` where the collection has several rich text fields, then
/// the fields in schema order: links by slug where `known`
/// has one (`ann`, `authors/ann`), else by id; uploads by path where this run pulled them
/// (`../media/card.png`), else as `media:<collection>/<id>`; other rich text as Markdown.
/// Then the whole-file check (M13): the text, read back by push's reader with its slugs
/// and paths mapped back to ids, must hold every field as stored.
#[allow(clippy::too_many_arguments)]
pub fn to_markdown_file(
    site: &Site,
    collection: &str,
    rel: &Path,
    schema: &CollectionSchema,
    draft: &Map<String, Value>,
    published: Option<&Map<String, Value>>,
    id: Uuid,
    known: &Known,
) -> Option<Result<String, String>> {
    let (body, several) = body_field(schema, draft)?;
    let stored = input(schema, draft);
    if published.is_some_and(|p| published_copy(schema, &stored, p).is_some()) {
        return Some(Err(
            "the published copy, which differs from the draft".into()
        ));
    }
    let slug = |c: &str, v: &Value| {
        let id = as_id(v.as_str()?)?;
        known.slugs.get(&(c.to_owned(), id)).cloned()
    };
    let upload = |c: &str, v: &Value| {
        let id = as_id(v.as_str()?)?;
        known.uploads.get(&(c.to_owned(), id)).cloned()
    };
    let ctx = RenderCtx {
        link_url: &|_, _| None,
        title: &|_, _| None,
        slug: &slug,
        upload: &upload,
    };
    Some(write_and_check(
        (site, collection, rel),
        schema,
        (&body.name, several),
        stored,
        published.is_some(),
        id,
        (&ctx, known),
    ))
}

/// [`to_markdown_file`] once it's known a body can hold `body`.
fn write_and_check(
    (site, collection, rel): (&Site, &str, &Path),
    schema: &CollectionSchema,
    (body, several): (&str, bool),
    stored: Vec<(&str, Value)>,
    published: bool,
    id: Uuid,
    (ctx, known): (&RenderCtx, &Known),
) -> Result<String, String> {
    let id_of = |c: &str, s: &str| {
        let id = known.ids.get(&(c.to_owned(), s.to_owned()))?;
        Some(id.to_string())
    };
    // Every rich text value, nested too, first: its own check names what's lost.
    let mut stored = Value::Object(stored.into_iter().map(|(k, v)| (k.into(), v)).collect());
    let mut lost = None;
    each_field(schema.data(), &mut stored, "", &mut |f, v, at| {
        // Push reads a point's front matter coordinates as text, never as numbers.
        if lost.is_none() && !v.is_null() && matches!(f.kind, FieldKind::Point) {
            lost = Some(format!(
                "the point in {at}, which front matter can't keep exactly"
            ));
        }
        if lost.is_none() && v.is_object() && matches!(f.kind, FieldKind::RichText { .. }) {
            lost = richtext::markdown_round_trip_loss(v, &f.kind, ctx, &id_of)
                .map(|what| format!("{what} in {at}"));
        }
    });
    if let Some(lost) = lost {
        return Err(lost);
    }
    // What the file holds, and what push should read back from it: rich text as Markdown,
    // links as stored.
    let mut want = stored.clone();
    let mut file = stored;
    let from = rel.parent().unwrap_or(Path::new(""));
    each_field(
        schema.data(),
        &mut file,
        "",
        &mut |f, v, at| match &f.kind {
            // The body's paths go in once its text is read below.
            FieldKind::RichText { .. } if v.is_object() => {
                let md = richtext::to_markdown(v, &f.kind, ctx);
                *v = match at == body {
                    true => md,
                    false => known.with_paths(md, &f.kind, from),
                }
                .into()
            }
            FieldKind::Relationship {
                relation_to,
                has_many,
                ..
            } => {
                for v in items(v, *has_many) {
                    let Some((c, id)) = target(v, relation_to) else {
                        continue;
                    };
                    let slug = known.slugs.get(&(c.clone(), id));
                    *v = match (slug, relation_to.is_polymorphic()) {
                        (Some(s), false) => s.clone().into(),
                        (Some(s), true) => format!("{c}/{s}").into(),
                        (None, false) => json!({"id": id.to_string()}),
                        (None, true) => json!({"relationTo": c, "id": id.to_string()}),
                    };
                }
            }
            FieldKind::Upload {
                relation_to,
                has_many,
                ..
            } => {
                for v in items(v, *has_many) {
                    if let Some((c, id)) = target(v, relation_to) {
                        // In its collection's folder, so push finds which, among several.
                        let path = known.path(from, &c, id);
                        *v = path.unwrap_or_else(|| format!("media:{c}/{id}")).into();
                    }
                }
            }
            _ => {}
        },
    );
    let Value::Object(mut file) = file else {
        unreachable!("an object stays an object")
    };
    // The body: Markdown after the front matter, or, where it would be blank (which sets
    // nothing), a front matter value.
    let text = match file.get(body) {
        Some(Value::String(md)) if !md.trim().is_empty() => {
            let md = format!("{}\n", md.trim_end_matches('\n'));
            file.remove(body);
            md
        }
        _ => String::new(),
    };
    if !text.is_empty() {
        want[body] = json!({"format": "markdown", "value": text});
    }
    let text = match schema.data().iter().find(|f| f.name == body) {
        Some(f) => known.with_paths(text, &f.kind, from),
        None => text,
    };
    each_field(schema.data(), &mut want, "", &mut |f, v, at| {
        let written = at == body && !text.is_empty();
        if !written && matches!(f.kind, FieldKind::RichText { .. }) && v.is_object() {
            *v = json!({"format": "markdown", "value": richtext::to_markdown(v, &f.kind, ctx)});
        }
    });

    let status = schema.drafts().then_some(match published {
        true => "published",
        false => "draft",
    });
    let id_value = Value::String(id.to_string());
    let status_value = status.map(Value::from);
    let mut top: Vec<(&str, &Value, Option<&FieldKind>)> = vec![("id", &id_value, None)];
    if let Some(s) = &status_value {
        top.push(("_status", s, None));
    }
    // Push needs it to know where a body goes only when there's a choice and a body.
    let body_value = Value::String(body.to_owned());
    if several && !text.is_empty() {
        top.push(("_body", &body_value, None));
    }
    // In schema order, nested keys too: a map is in key order.
    let fields =
        (schema.data().iter()).filter_map(|f| Some((file.get_key_value(&f.name)?, &f.kind)));
    top.extend(fields.map(|((k, v), kind)| (k.as_str(), v, Some(kind))));
    let src = front_matter::write(&top)? + &text;

    // Read back as push reads it.
    let mut back = read_document(site, collection, rel, &src).map_err(|e| {
        let first = e.first().map_or("", String::as_str);
        format!("a value that doesn't read back: {first}")
    })?;
    if back.id != Some(id) {
        return Err("its id".into());
    }
    let want_status = status.map(|s| match s {
        "published" => Status::Published,
        _ => Status::Draft,
    });
    if back.status != want_status {
        return Err("its _status".into());
    }
    // Each path back to the upload it names, as push finds it: a field's value becomes its
    // id, an image's destination `media:<collection>/<id>`.
    // Each edit: the span, what goes there, and whether it's a directive's path alone.
    type Edit = (std::ops::Range<usize>, String, bool);
    let mut images: BTreeMap<&str, Vec<Edit>> = BTreeMap::new();
    for l in &back.locals {
        if l.spot == Spot::Link {
            return Err(format!(
                "a link to the local file {} in {}, which push doesn't upload",
                l.path, l.at
            ));
        }
        let named = known.named(from, &l.path, matches!(l.spot, Spot::Image(_)));
        // As push picks: the field's only collection, or the one whose folder holds it.
        let pick = |c: &str, file: &Path| {
            super::super::push::target_for(&l.targets, file, None).is_ok_and(|t| t == c)
        };
        let Some((c, id)) = named.filter(|(c, id)| {
            (known.files.get(&(c.clone(), *id))).is_some_and(|file| pick(c, file))
        }) else {
            return Err(format!(
                "the upload {} in {}, which push wouldn't find",
                l.path, l.at
            ));
        };
        match &l.spot {
            // As push places it: an id, or `{relationTo, value}` where the field takes
            // several collections.
            Spot::Field(many) => match value_at(&mut back.fields, &l.at) {
                Some(v) if *many => *v = json!({"relationTo": c, "value": id.to_string()}),
                Some(v) => *v = id.to_string().into(),
                None => return Err(format!("a difference at {}", l.at)),
            },
            Spot::Image(span) => (images.entry(&l.at).or_default()).push((
                span.clone(),
                format!("media:{c}/{id}"),
                false,
            )),
            Spot::Directive(span) => {
                (images.entry(&l.at).or_default()).push((span.clone(), format!("{c}/{id}"), true))
            }
            _ => return Err(format!("a difference at {}", l.at)),
        }
    }
    for (at, mut edits) in images {
        let src = value_at(&mut back.fields, at).and_then(|v| v.get_mut("value"));
        let Some(Value::String(src)) = src else {
            return Err(format!("a difference at {at}"));
        };
        edits.sort_by_key(|(span, ..)| std::cmp::Reverse(span.start));
        for (span, dest, directive) in edits {
            // A directive's span is its path alone.
            if directive {
                src.replace_range(span, &dest);
                continue;
            }
            // `![alt](<path>)`: the destination is all after the last `](`.
            let image = src.get(span.clone()).filter(|image| image.ends_with(')'));
            let start = image.and_then(|image| image.rfind("]("));
            let Some(start) = start else {
                return Err(format!("a difference at {at}"));
            };
            src.replace_range(span.start + start + 2..span.end - 1, &dest);
        }
    }
    for r in back.refs.iter().filter(|r| !r.rich) {
        let found = known.ids.get(&(r.collection.clone(), r.slug.clone()));
        let (Some(found), Some(v)) = (found, value_at(&mut back.fields, &r.at)) else {
            return Err(format!("a difference at {}", r.at));
        };
        *v = found.to_string().into();
    }
    let Value::Object(want) = want else {
        unreachable!("an object stays an object")
    };
    let names = schema.data().iter().map(|f| f.name.as_str());
    let names = names.filter(|n| want.contains_key(*n) || back.fields.contains_key(*n));
    for n in names {
        // As push compares: numbers by value, so `3.0` read back as `3` is the same.
        let same = match (want.get(n), back.fields.get(n)) {
            (Some(w), Some(b)) => tachyon_core::publish::same(w, b),
            (w, b) => w == b,
        };
        if !same {
            return Err(format!("a difference at {n}"));
        }
    }
    if back.fields.len() != want.len() {
        return Err("a difference".into());
    }
    Ok(src)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::response::{IntoResponse, Response};
    use serde::Deserialize;

    use super::*;
    use crate::content::Remote;

    const ANN: Uuid = Uuid::from_u128(0x0193_0000_0000_7000_8000_0000_0000_00a1);

    /// A stub serving `api/authors`, each query answered by `answer`; the queries seen.
    async fn stub(
        answer: impl Fn(&str) -> Response + Clone + Send + Sync + 'static,
    ) -> (Client, Arc<Mutex<Vec<String>>>) {
        use axum::extract::RawQuery;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        let app = axum::Router::new().route(
            "/api/authors",
            axum::routing::get(move |RawQuery(q): RawQuery| {
                let (s, answer) = (s.clone(), answer.clone());
                async move {
                    let q = q.unwrap_or_default();
                    s.lock().unwrap().push(q.clone());
                    answer(&q)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let base = client::server_url(&format!("http://{addr}")).unwrap();
        (client::connect(base, "k").unwrap(), seen)
    }

    fn site() -> Site {
        let schema = json!({"slug": "authors", "fields": [{"name": "slug", "type": "slug"}]});
        let remote = Remote {
            schema: CollectionSchema::deserialize(schema).unwrap(),
            drafts: false,
            access: json!({"read": true}),
        };
        Site {
            collections: BTreeMap::from([("authors".to_owned(), remote)]),
            globals: BTreeMap::new(),
            allow_id_on_create: false,
        }
    }

    fn ann() -> BTreeMap<String, BTreeSet<Uuid>> {
        BTreeMap::from([("authors".to_owned(), BTreeSet::from([ANN]))])
    }

    #[tokio::test]
    async fn each_linked_document_is_asked_for_once_a_run() {
        let (client, seen) = stub(|_| {
            axum::Json(json!({"docs": [{"id": ANN.to_string(), "slug": "ann"}],
                "hasNextPage": false}))
            .into_response()
        })
        .await;
        let mut known = Known::default();
        known.lookup(&client, &site(), ann()).await.unwrap();
        known.lookup(&client, &site(), ann()).await.unwrap();
        assert_eq!(
            known.slugs.get(&("authors".to_owned(), ANN)).unwrap(),
            "ann"
        );
        // Once by id, once by slug as push asks.
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!(seen[0].contains("where[id][in]="), "{seen:?}");
        assert!(seen[1].contains("where[slug][in]=ann"), "{seen:?}");
    }

    #[tokio::test]
    async fn a_collection_that_cant_be_looked_up_is_linked_by_id() {
        let (client, seen) =
            stub(|_| (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response()).await;
        let mut known = Known::default();
        known.lookup(&client, &site(), ann()).await.unwrap();
        assert_eq!(
            known.broken["authors"],
            "GET /api/authors answered 500: boom"
        );
        assert!(known.slugs.is_empty() && known.ids.is_empty());
        // Not asked again this run, for another document either.
        let n = seen.lock().unwrap().len();
        let other = BTreeMap::from([("authors".to_owned(), BTreeSet::from([Uuid::from_u128(7)]))]);
        known.lookup(&client, &site(), other).await.unwrap();
        assert_eq!(seen.lock().unwrap().len(), n);
    }

    #[tokio::test]
    async fn a_lookup_past_the_budget_links_by_id() {
        let (client, _) = stub(|_| {
            axum::Json(json!({"docs": [{"id": ANN.to_string(), "slug": "ann",
                "bio": "a".repeat(1_200_000)}], "hasNextPage": false}))
            .into_response()
        })
        .await;
        let mut known = Known::default();
        known
            .lookup_within(&client, &site(), ann(), 1 << 20)
            .await
            .unwrap();
        assert!(
            known.broken["authors"].starts_with("authors: its documents need more than 1 MiB"),
            "{:?}",
            known.broken
        );
        assert!(known.slugs.is_empty());
        // Under the budget, the same answer is taken.
        let mut known = Known::default();
        known.lookup(&client, &site(), ann()).await.unwrap();
        assert_eq!(known.slugs.len(), 1);
    }

    #[tokio::test]
    async fn a_slug_answer_past_the_budget_records_nothing() {
        let other = Uuid::from_u128(7);
        let by_id = json!({"id": ANN.to_string(), "slug": "ann", "bio": "a".repeat(4000)});
        let doc = by_id.clone();
        // By slug, two documents hold `ann`: only the first fits.
        let (client, _) = stub(move |q| {
            let docs = if q.contains("where[id][in]") {
                json!([doc])
            } else {
                json!([{"id": ANN.to_string(), "slug": "ann"},
                    {"id": other.to_string(), "slug": "ann"}])
            };
            axum::Json(json!({"docs": docs, "hasNextPage": false})).into_response()
        })
        .await;
        let budget = weight(&by_id) + "ann".len() + 36 + 10;
        let mut known = Known::default();
        known
            .lookup_within(&client, &site(), ann(), budget)
            .await
            .unwrap();
        assert!(known.broken.contains_key("authors"), "{:?}", known.broken);
        assert!(known.pushed.is_empty(), "{:?}", known.pushed);
    }

    /// `places`, a point, a number and a body, as push's reader and the check see it.
    fn places(draft: Value) -> Option<Result<String, String>> {
        let schema = json!({"slug": "places", "fields": [
            {"name": "at", "type": "point"},
            {"name": "n", "type": "number"},
            {"name": "body", "type": "richText"},
        ]});
        let schema = CollectionSchema::deserialize(schema).unwrap();
        let remote = Remote {
            schema: schema.clone(),
            drafts: false,
            access: json!({"read": true}),
        };
        let site = Site {
            collections: BTreeMap::from([("places".to_owned(), remote)]),
            globals: BTreeMap::new(),
            allow_id_on_create: false,
        };
        let Value::Object(draft) = draft else {
            unreachable!()
        };
        let rel = Path::new("places/p.md");
        to_markdown_file(
            &site,
            "places",
            rel,
            &schema,
            &draft,
            None,
            ANN,
            &Known::default(),
        )
    }

    /// `notes`, with two rich text fields, as a `.md`.
    fn notes(draft: Value) -> Result<String, String> {
        let schema = json!({"slug": "notes", "fields": [
            {"name": "intro", "type": "richText"},
            {"name": "body", "type": "richText"},
        ]});
        let schema = CollectionSchema::deserialize(schema).unwrap();
        let remote = Remote {
            schema: schema.clone(),
            drafts: false,
            access: json!({"read": true}),
        };
        let site = Site {
            collections: BTreeMap::from([("notes".to_owned(), remote)]),
            globals: BTreeMap::new(),
            allow_id_on_create: false,
        };
        let Value::Object(draft) = draft else {
            unreachable!()
        };
        let rel = Path::new("notes/n.md");
        to_markdown_file(
            &site,
            "notes",
            rel,
            &schema,
            &draft,
            None,
            ANN,
            &Known::default(),
        )
        .expect("two rich text fields take Markdown")
    }

    #[test]
    fn several_rich_text_fields_name_the_body_and_keep_the_rest_in_front_matter() {
        let schema = CollectionSchema::deserialize(json!({"slug": "x", "fields": [
            {"name": "t", "type": "richText"}
        ]}))
        .unwrap();
        let kind = schema.data()[0].kind.clone();
        let text = |md: &str| richtext::from_markdown(md, &kind).unwrap();
        // The first that holds something is the body; the other is Markdown in front matter.
        let md =
            notes(json!({"intro": text("Hello *there*."), "body": text("Long text.")})).unwrap();
        assert!(md.contains("\n_body: intro\n"), "{md}");
        assert!(md.contains("\nbody: "), "{md}");
        assert!(md.ends_with("Hello *there*.\n"), "{md}");
        let md = notes(json!({"body": text("Only this.")})).unwrap();
        assert!(md.contains("\n_body: body\n"), "{md}");
        assert!(md.ends_with("Only this.\n"), "{md}");
        // No body to place: nothing to name.
        let md = notes(json!({})).unwrap();
        assert!(!md.contains("_body"), "{md}");
    }

    /// `shots`, an upload field and a body taking `media`, as a `.md` with `known`.
    fn shot(known: &Known) -> Result<String, String> {
        shot_with(known, &format!("![](media:media/{ANN})"))
    }

    /// [`shot`] with a body read from `md`, its `https://a.example/` links made relative.
    fn shot_with(known: &Known, md: &str) -> Result<String, String> {
        let schema = json!({"slug": "shots", "fields": [
            {"name": "cover", "type": "upload", "relationTo": "media"},
            {"name": "body", "type": "richText", "relationTo": ["media"],
                "upload": {"collections": {"media": {}}}},
        ]});
        let schema = CollectionSchema::deserialize(schema).unwrap();
        let media = json!({"slug": "media", "upload": true, "fields": []});
        let remote = |schema| Remote {
            schema,
            drafts: false,
            access: json!({"read": true}),
        };
        let site = Site {
            collections: BTreeMap::from([
                ("shots".to_owned(), remote(schema.clone())),
                (
                    "media".to_owned(),
                    remote(CollectionSchema::deserialize(media).unwrap()),
                ),
            ]),
            globals: BTreeMap::new(),
            allow_id_on_create: false,
        };
        let kind = &body_field(&schema, &Map::new()).unwrap().0.kind;
        let body = richtext::from_markdown(md, kind).unwrap();
        let body: Value =
            serde_json::from_str(&(body.to_string()).replace("https://a.example/", "./")).unwrap();
        let draft = json!({"cover": ANN.to_string(), "body": body});
        let Value::Object(draft) = draft else {
            unreachable!()
        };
        let rel = Path::new("shots/s.md");
        to_markdown_file(&site, "shots", rel, &schema, &draft, None, ANN, known).unwrap()
    }

    fn with_upload(dir: &Path) -> Known {
        let mut known = Known::default();
        let view = UploadView {
            url: String::new(),
            width: None,
            height: None,
            alt: Some("A".into()),
            mime_type: "image/png".into(),
            filename: "a.png".into(),
            srcset: Vec::new(),
            sources: Vec::new(),
        };
        known.uploads.insert(("media".to_owned(), ANN), view);
        known.pulled(dir, "media", ANN, Path::new("media/a.png"));
        known
    }

    #[test]
    fn a_pulled_upload_is_its_path_and_reads_back_as_its_id() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("media")).unwrap();
        std::fs::write(dir.path().join("media/a.png"), b"png").unwrap();
        let md = shot(&with_upload(dir.path())).unwrap();
        assert!(md.contains("\ncover: ../media/a.png\n"), "{md}");
        assert!(md.ends_with("![A](../media/a.png)\n"), "{md}");
        // Not pulled this run: by id.
        let md = shot(&Known {
            files: HashMap::new(),
            by_file: HashMap::new(),
            ..with_upload(dir.path())
        })
        .unwrap();
        assert!(
            md.contains(&format!("\ncover: media:media/{ANN}\n")),
            "{md}"
        );
    }

    /// The server refuses a relative link, so none is stored; one that was is lost to
    /// Markdown before its path is judged, and never called an upload.
    #[test]
    fn a_stored_link_to_a_local_file_isnt_called_an_upload() {
        let dir = tempfile::tempdir().unwrap();
        let md = format!("![](media:media/{ANN})\n\n[the brochure](https://a.example/b.pdf)");
        let why = shot_with(&with_upload(dir.path()), &md).unwrap_err();
        assert_eq!(why, "a difference at content.1.content.0 in body");
    }

    #[test]
    fn a_path_push_wouldnt_find_is_json_and_says_why() {
        // The file isn't there: push couldn't open it.
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            shot(&with_upload(dir.path())).unwrap_err(),
            "the upload ../media/a.png in cover, which push wouldn't find"
        );
    }

    #[test]
    fn a_whole_float_that_reads_back_equal_is_markdown() {
        let md = places(json!({"n": 3.0, "at": null})).unwrap().unwrap();
        assert!(md.contains("\n\"n\": 3.0\n"), "{md}");
    }

    /// Rows, groups and blocks keep their keys in schema order, as the top level does,
    /// after a row's own `id` and `blockType`.
    #[test]
    fn nested_keys_follow_schema_order() {
        let schema = json!({"slug": "compare", "fields": [
            {"name": "rows", "type": "array", "fields": [
                {"name": "topic", "type": "text"}, {"name": "them", "type": "text"},
                {"name": "meta", "type": "group", "fields": [
                    {"name": "z", "type": "text"}, {"name": "a", "type": "text"},
                ]},
            ]},
            {"name": "layout", "type": "blocks", "blocks": [{"slug": "quote", "fields": [
                {"name": "text", "type": "text"}, {"name": "by", "type": "text"},
            ]}]},
            {"name": "body", "type": "richText"},
        ]});
        let schema = CollectionSchema::deserialize(schema).unwrap();
        let remote = Remote {
            schema: schema.clone(),
            drafts: false,
            access: json!({"read": true}),
        };
        let site = Site {
            collections: BTreeMap::from([("compare".to_owned(), remote)]),
            globals: BTreeMap::new(),
            allow_id_on_create: false,
        };
        let Value::Object(draft) = json!({
            "rows": [{"topic": "t", "them": "x", "meta": {"z": "1", "a": "2"}}],
            "layout": [{"id": "b1", "blockType": "quote", "text": "q", "by": "ann"}],
        }) else {
            unreachable!()
        };
        let rel = Path::new("compare/c.md");
        let md = to_markdown_file(
            &site,
            "compare",
            rel,
            &schema,
            &draft,
            None,
            ANN,
            &Known::default(),
        );
        let md = md.unwrap().unwrap();
        let want = concat!(
            "rows:\n- topic: t\n  them: x\n  meta:\n    z: \"1\"\n    a: \"2\"\n",
            "layout:\n- id: b1\n  blockType: quote\n  text: q\n  by: ann\n---\n",
        );
        assert!(md.ends_with(want), "{md}");
    }

    #[test]
    fn a_point_says_why_it_isnt_markdown() {
        let why = places(json!({"at": [1.5, 2.5], "n": 3}))
            .unwrap()
            .unwrap_err();
        assert_eq!(
            why,
            "the point in at, which front matter can't keep exactly"
        );
    }
}
