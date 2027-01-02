//! Matching files to server documents and resolving their links (spec D5).

use super::*;

/// Which server document a file is (spec D5).
#[derive(Debug)]
pub enum Matched {
    Existing {
        id: Uuid,
        /// As read: `depth=0`, the draft where the key reads drafts.
        stored: Map<String, Value>,
        /// What `--publish` sends as its precondition, when the run didn't write it.
        updated_at: String,
        /// What to say about the match, like "matched by slug; its id here is …", where
        /// the file's id isn't the id here.
        said: Option<String>,
    },
    Create {
        /// Send the file's `id`: the server takes ids on create.
        send_id: bool,
        said: Option<String>,
    },
    Failed(String),
    /// Left out by `--mode`, and why: not written, and not a failure.
    Skipped(String),
}

/// The longest URL a slug lookup sends (spec M8).
pub(crate) const MAX_URL: usize = 4096;
/// The most values the server takes in one `[in]`, and the most documents in a page.
pub(crate) const MAX_IN: usize = 100;

/// Why `--mode update` skips a file.
pub(super) const NOT_HERE: &str = "it's not here, and --mode update only changes what is";
/// Why `--mode create` skips a file.
pub(super) const HERE_ALREADY: &str = "it's here already, and --mode create only makes what isn't";

/// `f`'s value in `input`, as a lookup by it sends it: text, or a number.
pub(super) fn match_value(input: &Input, f: &str) -> Option<String> {
    match input.fields.get(f) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

/// The most pages one list lookup follows.
pub(super) const MAX_PAGES: usize = 100;

/// Why a lookup gave no answer: the file's problem, or the run's (spec D15).
pub(crate) enum Why {
    File(String),
    /// The server is unreachable, the path was refused, or the key was: exit 2.
    Stop(Fatal),
}

impl From<String> for Why {
    fn from(s: String) -> Self {
        Why::File(s)
    }
}

impl From<Fatal> for Why {
    fn from(f: Fatal) -> Self {
        Why::Stop(f)
    }
}

impl From<&str> for Why {
    fn from(s: &str) -> Self {
        Why::File(s.into())
    }
}

/// Matches each file to a server document, in D5's one order: its `id`, then its slug (or
/// the unique `match_field`'s value, where given), else a create. Only reads: every file that can't be matched safely fails before any write.
/// An unreachable server, a refused path or a refused key stops the run (spec D15).
pub async fn match_all(
    client: &Client,
    site: &Site,
    inputs: &[Input],
    how: Matching<'_>,
) -> Result<Vec<Matched>, Fatal> {
    let mut out = Vec::with_capacity(inputs.len());
    // shortcut: one file at a time; run them concurrently if big pushes are slow
    for input in inputs {
        out.push(match match_one(client, site, input, how).await {
            Ok(m) => m,
            Err(Why::File(why)) => Matched::Failed(why),
            Err(Why::Stop(f)) => return Err(f),
        });
    }
    // A slug that a file matched by id renames its document away from is free: another
    // file whose slug found that document is a new one, made after the rename.
    let freed: HashMap<Key, (Uuid, usize)> = (inputs.iter().zip(&out).enumerate())
        .filter_map(|(n, (i, m))| match m {
            Matched::Existing { id, stored, .. } if i.id == Some(*id) => {
                let field = site.collections.get(&i.collection)?.schema.slug_field()?;
                let was = stored.get(&field.name)?.as_str()?;
                let at = (i.collection.clone(), was.to_owned());
                (Some(was) != i.slug.as_deref()).then_some((at, (*id, n)))
            }
            _ => None,
        })
        .collect();
    // Each create taking a freed slug: the rename's id and file.
    let mut taken: Vec<Option<(Uuid, usize)>> = vec![None; inputs.len()];
    for (n, (input, m)) in inputs.iter().zip(out.iter_mut()).enumerate() {
        let c = &input.collection;
        if let Matched::Existing { id, .. } = m
            && input.id != Some(*id)
            && let Some(slug) = &input.slug
            && let Some(&(by, r)) = freed.get(&(c.clone(), slug.clone()))
            && by == *id
        {
            *m = create(site, input);
            taken[n] = Some((by, r));
        }
        // A document the key can't read, or may not (a conditional rule can hide it), the
        // next push can't find, and would create again: even with an `id`, which misses,
        // then 409s, then is retried without it.
        let why = match site.collections.get(c) {
            Some(r) if r.schema.drafts() && !r.drafts => Some(format!(
                "this key can't read the drafts it would create in {c}; it needs read:drafts"
            )),
            Some(r) if r.schema.drafts() && r.access["readDrafts"] == "conditional" => {
                Some(format!(
                    "this key reads drafts in {c} only conditionally, so push can't find what it would create; use a key with read:drafts for new files"
                ))
            }
            Some(r) if r.access["read"] == "conditional" => Some(format!(
                "this key reads {c} only conditionally, so push can't find what it would create; use a key that reads all of {c} for new files"
            )),
            _ => None,
        };
        if let Some(why) = why.filter(|_| matches!(m, Matched::Create { .. })) {
            *m = Matched::Failed(why);
        }
    }
    // Two files naming one document, or giving two documents one slug, by any step, both
    // fail (spec D5). Two files each matched by its own id may share a slug: the id key
    // catches one document named twice, and the slug is the server's to judge. Either the
    // server holds both already (pull writes the second by id), or one file renames its
    // document onto the other's slug, which is said.
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut twin: Vec<Option<usize>> = vec![None; inputs.len()];
    let by_id =
        |n: usize| matches!(&out[n], Matched::Existing { id, .. } if inputs[n].id == Some(*id));
    // Whether file `n` gives its document another slug than it has.
    let renamed = |n: usize| {
        let Matched::Existing { stored, .. } = &out[n] else {
            return false;
        };
        let field = site
            .collections
            .get(&inputs[n].collection)
            .and_then(|r| r.schema.slug_field());
        field.is_some_and(|f| {
            stored.get(&f.name).and_then(Value::as_str) != inputs[n].slug.as_deref()
        })
    };
    for (n, (input, m)) in inputs.iter().zip(&out).enumerate() {
        let c = &input.collection;
        let slug = input.slug.as_ref().map(|s| format!("{c}:{s}"));
        // Two files with one value of the field they're matched by name one document.
        let by_field = (how.field.filter(|_| c != "globals" && input.own.is_none()))
            .and_then(|f| Some(format!("{c}#{f}={}", match_value(input, f)?)));
        let slug = slug.into_iter().chain(by_field);
        let keys: Vec<String> = match m {
            Matched::Existing { .. } if c == "globals" => slug.into_iter().collect(),
            Matched::Existing { id, .. } => [format!("{c}/{id}")].into_iter().chain(slug).collect(),
            Matched::Create { .. } => (input.id.map(|id| format!("{c}/{id}")).into_iter())
                .chain(slug)
                .collect(),
            Matched::Failed(_) | Matched::Skipped(_) => vec![],
        };
        for k in keys {
            match seen.get(&k) {
                // A global has no id key: two files naming one are caught by its name alone.
                Some(&first)
                    if c != "globals"
                        && k.starts_with(&format!("{c}:"))
                        && by_id(n)
                        && by_id(first) =>
                {
                    for (r, o) in [(first, n), (n, first)] {
                        if renamed(r) {
                            let (r, o) = (inputs[r].file.display(), inputs[o].file.display());
                            let slug = input.slug.as_deref().unwrap_or_default();
                            eprintln!(
                                "{}",
                                shown(&format!(
                                    "! {r}: takes the slug {slug}, which {o} keeps too; the server decides whether two documents may share it"
                                ))
                            );
                        }
                    }
                }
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
    // A rename that failed here still holds its slug: the create taking it would make a
    // second document with it. (One that fails later, `run` catches.)
    for (n, t) in taken.into_iter().enumerate() {
        if let Some((id, r)) = t
            && matches!(out[r], Matched::Failed(_))
            && matches!(out[n], Matched::Create { .. })
        {
            let i = &inputs[n];
            out[n] = Matched::Failed(held(i, &id.to_string(), &inputs[r].file.to_string_lossy()));
        }
    }
    Ok(out)
}

/// Why `input`, a create taking the slug of document `id`, fails: `file` renaming that
/// document away from it failed.
pub(super) fn held(input: &Input, id: &str, file: &str) -> String {
    let named = q(&format!(
        "{}/{}",
        input.collection,
        input.slug.as_deref().unwrap_or_default()
    ));
    format!("{named} is still the slug of {id}, whose rename in {file} failed")
}

pub(super) async fn match_one(
    client: &Client,
    site: &Site,
    input: &Input,
    how: Matching<'_>,
) -> Result<Matched, Why> {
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

    // An upload is its file, found by `Uploads::resolve` in D7's order (spec D3, D5).
    if r.schema.upload.is_some() {
        let Some((id, _)) = input.own else {
            return Err("an upload needs its file; put it beside this".into());
        };
        if id.is_nil() {
            return Ok(Matched::Create {
                send_id: false,
                said: None,
            });
        }
        let one = format!("{base}/{id}?depth=0");
        let mut doc = find(client, &format!("{one}{}", draft_param(r))).await?;
        if doc.is_none() && r.drafts {
            doc = find(client, &one).await?;
        }
        let doc = doc.ok_or_else(|| format!("{c}/{id} went away while pushing"))?;
        // The line names it by its id here already.
        let said = (input.id.is_some_and(|was| was != id)).then(|| "matched by hash".into());
        return existing(doc, said);
    }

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

    // The field a file is found by, as the server names it, what it's called in a line,
    // and the file's value of it.
    let (field, what, value) = match how.field {
        // `push` checked the field is unique in every collection folder pushed.
        Some(f) => {
            let value =
                match_value(input, f).ok_or_else(|| format!("the file has no {f} to match by"))?;
            (f, f, value)
        }
        None => {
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
            (field.name.as_str(), "slug", slug.to_owned())
        }
    };
    let slug = value.as_str();
    let list = format!(
        "{base}?where[{field}][equals]={}&depth=0&limit={MAX_IN}",
        encode(slug)
    );
    // A draft list falls back to the published copy where the draft is hidden: such a hit
    // isn't this slug's draft, so it's left to the published check below. Two hits that
    // are drafts decide.
    // shortcut: one page; past MAX_IN hidden hits sharing a slug, a second draft is missed.
    let (listed, _) = page(client, &format!("{list}{}", draft_param(r))).await?;
    let mut hits = Vec::new();
    for doc in listed {
        if hits.len() == 2 {
            break;
        }
        let id = doc["id"].as_str().unwrap_or_default();
        if r.drafts
            && r.access["readDrafts"] != true
            && find(client, &format!("{base}/{}?depth=0&draft=true", seg(id)?))
                .await?
                .is_none()
        {
            continue;
        }
        hits.push(doc);
    }
    match hits.as_slice() {
        [doc] => {
            let found = doc["id"].as_str().unwrap_or_default();
            let said = (input.id.filter(|was| was.to_string() != found))
                .map(|_| format!("matched by {what}; its id here is {found}"));
            return existing(doc.clone(), said);
        }
        [a, b, ..] => {
            return Err(format!(
                "two documents here have the {what} {slug}: {} and {}; push with `id:` to pick one",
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
        // It's here: `--mode create` leaves it, as any document found.
        if how.mode == Mode::Create {
            return Ok(Matched::Skipped(HERE_ALREADY.into()));
        }
        let id = doc["id"].as_str().unwrap_or_default();
        let draft = find(client, &format!("{base}/{}?depth=0&draft=true", seg(id)?)).await?;
        let plain = |v: &Value| match v {
            Value::String(s) => s.clone(),
            v => v.to_string(),
        };
        let now = match draft.as_ref().and_then(|d| d.get(field)) {
            Some(v) if what == "slug" => format!("is now {}", plain(v)),
            Some(v) => format!("has {what} {}", plain(v)),
            None => "is hidden from this key".into(),
        };
        let was = match what {
            "slug" => format!("as {slug}"),
            _ => format!("with {what} {slug}"),
        };
        return Err(format!(
            "published {was} on {id}, whose draft {now}; push with `id:` to pick it"
        )
        .into());
    }
    Ok(create(site, input))
}

/// A create of `input`'s document, with its `id` where the server takes ids.
pub(super) fn create(site: &Site, input: &Input) -> Matched {
    let off = input.id.is_some() && !site.allow_id_on_create;
    Matched::Create {
        send_id: input.id.is_some() && site.allow_id_on_create,
        said: off.then(|| "this server doesn't take ids on create".into()),
    }
}

pub(super) fn existing(doc: Value, said: Option<String>) -> Result<Matched, Why> {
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
        stored,
        said,
    })
}

pub(super) fn seg(s: &str) -> Result<&str, String> {
    client::segment(s).map_err(|Fatal(why)| why)
}

pub(crate) fn encode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// GETs `path`: the answer, or `None` on a 404.
pub(crate) async fn find(client: &Client, path: &str) -> Result<Option<Value>, Why> {
    match client.get_json(path).await {
        Ok(v) => Ok(Some(v)),
        Err(Failure::Status { status: 404, .. }) => Ok(None),
        Err(e) => Err(failed(client, "GET", path, e)),
    }
}

/// GETs the list at `path`: its `docs`, every page of them, up to `MAX_PAGES`.
pub(super) async fn docs(client: &Client, path: &str) -> Result<Vec<Value>, Why> {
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
pub(crate) async fn page(client: &Client, at: &str) -> Result<(Vec<Value>, bool), Why> {
    let mut v = (client.get_json(at).await).map_err(|e| failed(client, "GET", at, e))?;
    // `get`, never an index: an answer that isn't an object must not panic.
    let Some(Value::Array(found)) = v.get_mut("docs").map(Value::take) else {
        return Err(format!("GET /{} answered without docs", route(at)).into());
    };
    Ok((found, v.get("hasNextPage") == Some(&Value::Bool(true))))
}

/// `path` without its query.
pub(crate) fn route(path: &str) -> &str {
    path.split('?').next().unwrap_or_default()
}

/// A failed request: the run's when the server can't be reached or refused the key, else
/// the file's, with the server's words escaped, since they're untrusted.
pub(crate) fn failed(client: &Client, method: &str, path: &str, e: Failure) -> Why {
    match e {
        Failure::Stopped(f) => Why::Stop(f),
        Failure::Status { status: 401, .. } => Why::Stop(Fatal(format!(
            "{} refused the key (401); check TACHYON_API_KEY",
            client.base.as_str().trim_end_matches('/')
        ))),
        Failure::TooBig => Why::File(format!(
            "{method} /{} answered more than 16 MiB",
            route(path)
        )),
        Failure::Unsent(why) => Why::File(format!("{method} /{} broke off: {why}", route(path))),
        Failure::Status { status, body } => {
            let why = body["detail"]
                .as_str()
                .or(body["title"].as_str())
                .or(body.as_str());
            Why::File(format!(
                "{method} /{} answered {status}{}",
                route(path),
                why.map(|w| format!(": {}", client.their_words(w)))
                    .unwrap_or_default()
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

/// Checks every link by id in `inputs` (`links`: each file's field, collection and id)
/// names a document here, except those in `known`: made by this run with that id, or
/// found already. Looked up in `[in]` lists of ids (GET only); a collection the key
/// can't read, reads by a rule (it may link a document it can't see), or whose drafts it
/// can't read, is left to the server. Returns each file's links naming no document here,
/// each once, in the order the file first names it.
pub async fn check_ids(
    client: &Client,
    site: &Site,
    links: &[Vec<(String, String, Uuid)>],
    known: &HashSet<(String, Uuid)>,
) -> Result<Vec<Vec<(String, String, Uuid)>>, Fatal> {
    let checked = |c: &str, id: &Uuid| {
        let r = site.collections.get(c);
        !id.is_nil()
            && !known.contains(&(c.to_owned(), *id))
            && r.is_some_and(|r| r.access["read"] == true && (r.drafts || !r.schema.drafts()))
    };
    let mut wanted: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for (_, c, id) in links.iter().flatten().filter(|(_, c, id)| checked(c, id)) {
        wanted.entry(c).or_default().insert(id.to_string());
    }
    let mut found: HashSet<(String, String)> = HashSet::new();
    let mut unread: HashSet<&str> = HashSet::new();
    for (c, ids) in wanted {
        let r = &site.collections[c];
        match lookup_by(client, c, r, "id", ids.iter().map(String::as_str).collect()).await {
            Ok((ids, _)) => found.extend(ids.into_iter().map(|(id, _)| (c.to_owned(), id))),
            // Left to the server.
            Err(Why::File(_)) => {
                unread.insert(c);
            }
            Err(Why::Stop(f)) => return Err(f),
        }
    }
    Ok(links
        .iter()
        .map(|links| {
            let mut why: Vec<(String, String, Uuid)> = Vec::new();
            let missing = (links.iter())
                .filter(|(_, c, id)| checked(c, id) && !unread.contains(c.as_str()))
                .filter(|(_, c, id)| !found.contains(&(c.clone(), id.to_string())));
            for link in missing {
                if !why.contains(link) {
                    why.push(link.clone());
                }
            }
            why
        })
        .collect())
}

/// The value at `at` (`author`, `related.1`, `editor.value`) in `fields`.
pub(crate) fn value_at<'a>(fields: &'a mut Map<String, Value>, at: &str) -> Option<&'a mut Value> {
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
pub(crate) async fn lookup(
    client: &Client,
    c: &str,
    r: &Remote,
    slugs: BTreeSet<&str>,
) -> Result<(Vec<(String, String)>, Vec<String>), Why> {
    let Some(field) = r.schema.slug_field() else {
        return Err(format!("{c} has no slug field; link to it by {{id}}").into());
    };
    lookup_by(client, c, r, &field.name, slugs).await
}

/// Each of `values` of `c`'s field `field` found, with its document's id, as [`lookup`]
/// finds slugs; and the values too long to fit in a lookup's URL at all.
async fn lookup_by(
    client: &Client,
    c: &str,
    r: &Remote,
    field: &str,
    slugs: BTreeSet<&str>,
) -> Result<(Vec<(String, String)>, Vec<String>), Why> {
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
            field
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
                if let (Some(slug), Some(id)) = (doc[field].as_str(), doc["id"].as_str()) {
                    out.push((slug.to_owned(), id.to_owned()));
                }
            }
        }
        left.retain(|s| !out.iter().any(|(f, _)| f == s) && !too_long.iter().any(|t| t == s));
    }
    Ok((out, too_long))
}

#[cfg(test)]
mod tests {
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
                said,
                updated_at,
            } => {
                assert!(!updated_at.is_empty(), "{stored:?}");
                let status = stored.get("status").and_then(Value::as_str).unwrap_or("");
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
        let found = match_all(&client, &site, &inputs, Matching::default())
            .await
            .unwrap();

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
        let found = match_all(&client, &site, &inputs, Matching::default())
            .await
            .unwrap();
        assert_eq!(
            failed(&found[0]),
            format!(
                "published as hello-world on {id}, whose draft is now hello-there; push with `id:` to pick it"
            )
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_slug_never_matches_a_draft_hidden_from_the_key(pool: sqlx::PgPool) {
        let (port, admin) = support::serve(pool).await;
        // Drafts read only where the title is open.
        let notes = json!({"slug": "notes", "versions": {"drafts": true},
            "access": {"readDrafts": {"title": "open"}},
            "fields": [{"name": "title", "type": "text"}, {"name": "slug", "type": "slug"}]});
        support::apply_schema(&admin, notes).await;
        let publish = async |id: &str| {
            let at = format!("/api/notes/{id}/publish");
            let (status, res) = admin.send(Method::POST, &at, None).await;
            assert_eq!(status, 200, "{res}");
        };
        // Published as `alone`, its draft hidden.
        let alone = make(&admin, "notes", json!({"title": "shut", "slug": "alone"})).await;
        publish(&alone).await;
        // `shared`: one draft the key reads, and a published copy whose hidden draft has
        // moved on to another slug.
        let open = make(&admin, "notes", json!({"title": "open", "slug": "shared"})).await;
        let moved = make(&admin, "notes", json!({"title": "shut", "slug": "shared"})).await;
        publish(&moved).await;
        let rename = json!({"slug": "elsewhere"});
        let at = format!("/api/notes/{moved}");
        let (status, res) = admin.send(Method::PATCH, &at, Some(rename)).await;
        assert_eq!(status, 200, "{res}");
        let key = editor_key(&admin, &["notes:read:drafts"]).await;
        let (client, site) = connect(port, &key).await;

        let inputs = [
            input(&site, "notes", "notes/alone.md", "---\ntitle: shut\n---\n"),
            input(&site, "notes", "notes/shared.md", "---\ntitle: open\n---\n"),
        ];
        let found = match_all(&client, &site, &inputs, Matching::default())
            .await
            .unwrap();
        assert_eq!(
            failed(&found[0]),
            format!(
                "published as alone on {alone}, whose draft is hidden from this key; push with `id:` to pick it"
            )
        );
        let (id, stored, _, said) = existing(&found[1]);
        assert_eq!((id.as_str(), said), (open.as_str(), None));
        assert_eq!(stored["title"], "open");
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
            Matching::default(),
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
        let schema = json!({"slug": "site", "kind": "global",
            "fields": [{"name": "title", "type": "text"}]});
        support::apply_schema(&admin, schema).await;
        let (status, res) = (admin.send(
            Method::PATCH,
            "/api/globals/site",
            Some(json!({"title": "S"})),
        ))
        .await;
        assert_eq!(status, 200, "{res}");
        let gid = res["id"].as_str().unwrap().to_owned();
        let key = support::key(&admin, &["posts:read:drafts", "site:read"]).await;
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
            // One global, twice: both carry its id, as pulled.
            input(
                &site,
                "globals",
                "globals/site.md",
                &format!("---\nid: {gid}\n---\n"),
            ),
            input(
                &site,
                "globals",
                "globals/site.json",
                &format!("{{\"id\": \"{gid}\"}}"),
            ),
        ];
        let found = match_all(&client, &site, &inputs, Matching::default())
            .await
            .unwrap();
        assert_eq!(
            failed(&found[5]),
            "`globals/site.json` names the same document"
        );
        assert_eq!(
            failed(&found[6]),
            "`globals/site.md` names the same document"
        );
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
        let found = match_all(&client, &site, &inputs, Matching::default())
            .await
            .unwrap();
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
        let found = match_all(&client, &site, &inputs, Matching::default())
            .await
            .unwrap();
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
        let Err(Fatal(why)) = match_all(&client, &site, &inputs, Matching::default()).await else {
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
        let Err(Fatal(why)) = match_all(&client, &site, &inputs, Matching::default()).await else {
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
        let found = match_all(&client, &site, &inputs, Matching::default())
            .await
            .unwrap();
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
