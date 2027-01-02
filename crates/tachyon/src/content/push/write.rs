//! Writing in rounds, and saying what was written (spec D5, D6, D15).

use super::*;

/// A 409 on a create with the file's id, where nothing else can find the document.
pub(crate) const TAKEN: &str =
    "that id is taken here (in use, trashed or deleted); give the file a new id or remove it";

/// Said with a failed write that broke a link cycle (spec D6).
pub(super) const CYCLE: &str = "these files link to each other; push one without the link first";

/// At most this many of one 422's errors are printed (spec D15).
pub(super) const MAX_ERRORS: usize = 20;

/// The least width of a `+ create` line's name, which a short run's lines keep.
const CREATE_WIDTH: usize = 28;

/// What a push prints and counts (spec D15). Every line goes through [`shown`].
#[derive(Default)]
pub(super) struct Out {
    created: usize,
    updated: usize,
    unchanged: usize,
    failed: usize,
    /// Left out by `--mode`: a `!` line each, not counted as pushed.
    skipped: usize,
    /// Published with `--publish` (forecast, in a dry run): a `^ publish` line each.
    published: usize,
    /// Written but not published with `--publish`, skipped or failed.
    unpublished: usize,
    /// Written but not published with `--publish`, refused (`✗`): unlike a skip, that
    /// makes the exit code 1.
    publish_failed: usize,
    /// Local files uploaded, or replaced in place.
    pub(super) uploaded: usize,
    /// How wide a `+ create` line's name is padded: to the longest name the run creates,
    /// `CREATE_WIDTH` at least, so a long slug doesn't break the column.
    create_width: usize,
    /// The files that failed, as lines name them.
    pub(super) lost: HashSet<String>,
}

impl Out {
    /// A document line (`+ ~ =`), on stdout.
    pub(super) fn line(&self, s: &str) {
        println!("{}", shown(s));
    }

    /// A `!` note, on stderr.
    fn note(&self, s: &str) {
        eprintln!("{}", shown(s));
    }

    /// `file` failed, for each of `why` (at most `MAX_ERRORS` of them).
    pub(super) fn fail(&mut self, file: &str, why: &[String]) {
        for w in why.iter().take(MAX_ERRORS) {
            eprintln!("{}", shown(&format!("✗ {file}: {w}")));
        }
        if why.len() > MAX_ERRORS {
            let more = why.len() - MAX_ERRORS;
            eprintln!("{}", shown(&format!("✗ {file}: and {more} more")));
        }
        self.lost.insert(file.to_owned());
        self.failed += 1;
    }
}

/// One write still to do: a file's document, or the links a cycle left out of its create.
pub(super) enum Job {
    Doc(Matched),
    /// PATCH these fields of the document with this id, made without them; then say
    /// `said` with its `+ create` line, or, for an update, its `~ update` line of `diff`.
    Links {
        id: String,
        fields: Vec<String>,
        said: Option<String>,
        diff: Option<Vec<String>>,
        /// An update's draft as read, for the dry run's publish forecast.
        draft: Option<Map<String, Value>>,
    },
}

/// Collection and slug: how files link documents.
pub(super) type Key = (String, String);

/// Each file's links by id to a document the run makes with that id: the top-level field
/// holding the link, and the file that makes it.
pub(super) type Waits = HashMap<usize, Vec<(String, usize)>>;

/// Pushes what `walked` found under `dir`: reads each file, matches it, resolves its links,
/// compares it, then writes in rounds (spec D5, D6): each round writes every file whose
/// links all exist by then, updates first (renames before the rest), then creates. A cycle
/// among new documents is made without its links, which are PATCHed after. Local images
/// and upload paths are looked up first and uploaded just before the first write, into the
/// field's one upload collection, or `upload_to` where it has several (spec D7). `dry_run`
/// sends no write and prints the same lines.
pub async fn run(
    client: &Client,
    site: &Site,
    walked: Walk,
    args: &PushArgs,
) -> Result<Exit, Fatal> {
    let (dir, dry_run, publish) = (args.dir.as_path(), args.dry_run, args.publish);
    let upload_to = args.upload_to.as_deref();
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
            Entry::Upload {
                collection,
                file,
                sidecar,
            } => match read_upload(dir, site, &collection, &file, sidecar.as_deref()) {
                Ok(input) => inputs.push(input),
                Err(errors) => out.fail(&file.to_string_lossy(), &errors),
            },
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
                    Ok(input) => inputs.push(input),
                    Err(errors) => out.fail(&file, &errors),
                }
            }
        }
    }

    // Every file's own id: a link by id to one that fails before any write says so.
    let named: HashMap<(String, Uuid), String> = (inputs.iter())
        .filter_map(|i: &Input| {
            let file = i.file.to_string_lossy().into_owned();
            Some(((i.collection.clone(), i.id?), file))
        })
        .collect();
    let mut uploads = Uploads::new(dir);
    let (mut inputs, mut wants) =
        prepare(client, site, dir, inputs, upload_to, &mut uploads, &mut out).await?;

    let how = Matching {
        field: args.match_field.as_deref(),
        mode: args.mode,
    };
    let mut matched = match_all(client, site, &inputs, how).await?;
    // `--mode`: a file whose document is (or isn't) here already is left out, and said.
    for (i, m) in inputs.iter().zip(matched.iter_mut()) {
        let new = match m {
            Matched::Create { .. } => true,
            // A global never saved is made by its update.
            Matched::Existing { id, .. } => i.collection == "globals" && id.is_nil(),
            Matched::Failed(_) | Matched::Skipped(_) => continue,
        };
        let why = match (args.mode, new) {
            (Mode::Update, true) => NOT_HERE,
            (Mode::Create, false) => HERE_ALREADY,
            _ => continue,
        };
        *m = Matched::Skipped(why.into());
    }
    // A document found by `--match-field` keeps its slug, unless the file sets one: the
    // file's name didn't find it, so it doesn't rename it.
    if how.field.is_some() {
        for (i, m) in inputs.iter_mut().zip(&matched) {
            if let Matched::Existing { id, stored, .. } = m
                && i.slug_from_name
                && i.id != Some(*id)
                && let Some(f) = site
                    .collections
                    .get(&i.collection)
                    .and_then(|r| r.schema.slug_field())
            {
                i.fields.remove(&f.name);
                i.slug = stored
                    .get(&f.name)
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
        }
    }
    let key = |i: &Input| {
        (i.collection != "globals")
            .then(|| i.slug.clone().map(|s| (i.collection.clone(), s)))
            .flatten()
    };
    // Links to what this run creates or renames are let through the lookup.
    let known: HashSet<Key> = inputs
        .iter()
        .zip(&matched)
        .filter(|(_, m)| !matches!(m, Matched::Failed(_) | Matched::Skipped(_)))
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
    // Old slug to the rename freeing it: its new slug, file and id. A create taking that
    // slug waits for the rename, and fails if the rename does.
    let mut freeing: HashMap<Key, (Key, String, String)> = HashMap::new();
    // Slugs a rename here takes from another document: why a link by one fails.
    let mut twice: HashMap<Key, String> = HashMap::new();
    // Renames that failed before any write: their old slugs stay held.
    let mut dead: Vec<Key> = Vec::new();
    for (n, (m, failure)) in matched.into_iter().zip(failures).enumerate() {
        let file = inputs[n].file.to_string_lossy().into_owned();
        match (m, failure) {
            (Matched::Failed(why), _) => out.fail(&file, &[why]),
            (Matched::Skipped(why), _) => {
                out.note(&format!("! {file}: skipped; {why}"));
                out.skipped += 1;
            }
            (m, Some(why)) => {
                if let (Matched::Existing { id, stored, .. }, Some(k)) = (&m, key(&inputs[n]))
                    && let Some(was) = old_slug(site, &inputs[n], stored)
                {
                    freeing.insert(
                        (k.0.clone(), was),
                        (k.clone(), file.clone(), id.to_string()),
                    );
                    dead.push(k);
                }
                out.fail(&file, &[why]);
            }
            (m, None) => {
                match (&m, key(&inputs[n])) {
                    (Matched::Create { .. }, Some(k)) => {
                        creating.insert(k);
                    }
                    // A renamed document is linked by its new slug, unless another
                    // document here still holds it: then a link by it could mean either.
                    (Matched::Existing { id, stored, .. }, Some(k)) => {
                        if let Some(was) = old_slug(site, &inputs[n], stored) {
                            renaming.insert(k.clone());
                            let at = (k.0.clone(), was);
                            freeing.insert(at, (k.clone(), file.clone(), id.to_string()));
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
    // A file made with its own id (spec D5 step 3) is linked by it, as a JSON pull writes
    // links: a file linking one, in a link field or rich text, waits for it (D6). An upload
    // folder's file is uploaded before any write, so nothing waits for it.
    let made_as: HashMap<(&str, Uuid), usize> = (jobs.iter())
        .filter(|(n, j)| {
            matches!(j, Job::Doc(Matched::Create { send_id: true, .. })) && inputs[*n].own.is_none()
        })
        .filter_map(|(n, _)| Some(((inputs[*n].collection.as_str(), inputs[*n].id?), *n)))
        .collect();
    // Each file's links to those: the top-level field holding it, and the file it waits on.
    let by_id: Waits = (jobs.iter())
        .map(|(n, _)| {
            let to = id_links(site, &inputs[*n]).filter_map(|(f, c, id)| {
                let to = made_as.get(&(c.as_str(), id)).copied();
                to.filter(|d| d != n).map(|d| (f, d))
            });
            (*n, to.collect())
        })
        .collect();
    // What this run made (with its id, unless a dry run), and what it couldn't.
    let mut done: HashSet<Key> = HashSet::new();
    let mut lost: HashSet<Key> = known
        .iter()
        .filter(|k| !creating.contains(*k) && !ids.contains_key(*k))
        .cloned()
        .chain(dead)
        .collect();

    // A link by id must name a document here, or one this run makes with that id: a JSON
    // pull pushed to a server that doesn't take ids names the other server's (spec I5).
    // Checked before any write, the dry run's too, so both say the same.
    let mut known_ids: HashSet<(String, Uuid)> = (made_as.keys())
        .map(|(c, id)| (c.to_string(), *id))
        .collect();
    for (n, j) in &jobs {
        let input = &inputs[*n];
        match j {
            Job::Doc(Matched::Existing { id, .. }) => {
                known_ids.insert((input.collection.clone(), *id));
            }
            // A new upload keeps its sidecar's id where the server takes ids (spec D5).
            Job::Doc(Matched::Create { .. }) if input.own.is_some() && site.allow_id_on_create => {
                known_ids.extend(input.id.map(|id| (input.collection.clone(), id)));
            }
            _ => {}
        }
    }
    known_ids.extend((ids.iter()).filter_map(|((c, _), id)| Some((c.clone(), id.parse().ok()?))));
    known_ids.extend(
        wants
            .iter()
            .filter_map(|w| Some((w.target.clone(), w.got?.0))),
    );
    let links: Vec<Vec<(String, String, Uuid)>> = (jobs.iter())
        .map(|(n, _)| id_links(site, &inputs[*n]).collect())
        .collect();
    // Files not written: those that failed before now.
    let written: HashSet<&Path> = jobs
        .iter()
        .map(|(n, _)| inputs[*n].file.as_path())
        .collect();
    let mut failed_files: HashMap<(String, Uuid), String> = (named.into_iter())
        .filter(|(_, f)| !written.contains(Path::new(f)))
        .collect();
    let missing = check_ids(client, site, &links, &known_ids).await?;
    // A file failing here fails whatever links to it: a link to one says so.
    for ((n, _), m) in jobs.iter().zip(&missing) {
        let input = &inputs[*n];
        if let (false, Some(id)) = (m.is_empty(), input.id) {
            let file = input.file.to_string_lossy().into_owned();
            failed_files.insert((input.collection.clone(), id), file);
        }
    }
    let mut unlinked = HashSet::new();
    for ((n, _), m) in jobs.iter().zip(missing) {
        let file = inputs[*n].file.to_string_lossy().into_owned();
        let mut why: Vec<String> = Vec::new();
        for (f, c, id) in m {
            let line = match failed_files.get(&(c.clone(), id)).filter(|to| **to != file) {
                Some(to) => format!("{f}: {} wasn't written: its file failed", q(to)),
                None => format!("{f}: no document {id} in {c} here"),
            };
            if !why.contains(&line) {
                why.push(line);
            }
        }
        if !why.is_empty() {
            out.fail(&file, &why);
            lost.extend(key(&inputs[*n]));
            unlinked.insert(*n);
        }
    }
    jobs.retain(|(n, _)| !unlinked.contains(n));

    // Before the first write; each document compared as the writer will (spec D13).
    let docs = jobs.iter().filter_map(|(n, j)| match j {
        Job::Doc(m) => Some((&inputs[*n], m)),
        Job::Links { .. } => None,
    });
    // A slug a rename frees may name a new document by the time a link to it is written:
    // left out, a link to it reads as changed, so its update right is checked.
    let settled: HashMap<Key, String> = (ids.iter())
        .filter(|(k, _)| !freeing.contains_key(*k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut plan = Plan::of(site, docs, &settled);
    // A create on a cycle through a link by id is made without its links, which are
    // PATCHed after: that needs update. A chain is made in order and needs nothing.
    for n in by_id_cycles(&inputs, &jobs, &by_id, key) {
        plan.updates.insert(inputs[n].collection.clone());
    }
    // A file that won't be written uploads nothing, and needs no right to.
    wants.retain(|w| jobs.iter().any(|(n, _)| *n == w.input));
    // What the key can't create in a new upload fails its file before anything is sent,
    // dry run or not, and the files naming the same bytes with it.
    let refused = refusals(site, &inputs, &wants, &by_id, &uploads);
    for (n, errors) in &refused {
        out.fail(&inputs[*n].file.to_string_lossy(), errors);
    }
    jobs.retain(|(n, _)| !refused.contains_key(n));
    lost.extend(refused.keys().filter_map(|n| key(&inputs[*n])));
    wants.retain(|w| !refused.contains_key(&w.input));
    if dry_run {
        forecast(site, &inputs, &wants, &uploads, &mut out);
    }
    plan_uploads(site, &inputs, &wants, &by_id, &mut plan);
    preflight(site, &plan, publish)?;

    // The files go up just before the documents that use them; a file that fails fails
    // those documents.
    let mut dropped: HashSet<usize> = refused.into_keys().collect();
    if !dry_run && !wants.is_empty() {
        let failed = upload(
            client,
            site,
            &mut inputs,
            &mut wants,
            &by_id,
            &mut uploads,
            &mut out,
        )
        .await?;
        jobs.retain(|(n, _)| !failed.contains(n));
        lost.extend(failed.iter().filter_map(|n| key(&inputs[*n])));
        dropped.extend(failed);
    }

    let (images, linked) = images(&inputs, &wants, &uploads);
    // A global never saved is made by its update: `+ create` too.
    let creates = (jobs.iter()).filter(|(n, job)| match job {
        Job::Doc(Matched::Create { .. }) => inputs[*n].own.is_none(),
        Job::Doc(Matched::Existing { id, .. }) => inputs[*n].collection == "globals" && id.is_nil(),
        _ => false,
    });
    let widest = creates.map(|(n, _)| width(&name(&inputs[*n], ""))).max();
    out.create_width = widest.unwrap_or(0).max(CREATE_WIDTH);
    let mut w = Writer {
        client,
        site,
        dry_run,
        publish,
        scope_lost: false,
        out: &mut out,
        ids: &mut ids,
        fresh: &fresh,
        uploads: &uploads,
        images,
        linked,
        live: HashMap::new(),
        went_live: HashMap::new(),
        waiting: Vec::new(),
        risen: Vec::new(),
    };
    // A run stopped short still says each held document's line.
    let wrote = async {
        // The files the run made, and those that failed: what a link by id waits for.
        let (mut made_n, mut failed_n): (HashSet<usize>, HashSet<usize>) = Default::default();
        failed_n.extend(dropped);
        failed_n.extend(unlinked);
        while !jobs.is_empty() {
            // A file linking a document that couldn't be made, or by a slug that names two,
            // fails; and so does one linking that file, however far down the chain: until a
            // pass drops nothing more.
            let mut before = usize::MAX;
            while jobs.len() < before {
                before = jobs.len();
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
                    // A slug whose rename failed is still held.
                    let held = match (job, key(input).and_then(|k| freeing.get(&k))) {
                        (Job::Doc(Matched::Create { .. }), Some((to, file, id)))
                            if lost.contains(to) =>
                        {
                            Some(held(input, id, file))
                        }
                        _ => None,
                    };
                    let gone: Vec<String> = held
                        .into_iter()
                        .chain(input.refs.iter().filter_map(|r| {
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
                        }))
                        .chain(by_id.get(n).into_iter().flatten().filter_map(|(at, d)| {
                            let named = q(&name(&inputs[*d], ""));
                            (failed_n.contains(d)).then(|| {
                                format!("{at}: {named} wasn't written: its file failed{left}")
                            })
                        }))
                        .collect();
                    if gone.is_empty() {
                        return true;
                    }
                    w.out.fail(&input.file.to_string_lossy(), &gone);
                    if let Some(k) = key(input) {
                        lost.insert(k);
                    }
                    failed_n.insert(*n);
                    false
                });
            }
            // Front matter has the renamed document's id already; rich text names it by the
            // slug the server looks up as it writes. A file never waits on itself.
            // A create taking a slug a rename frees waits for the rename.
            let pending: HashSet<usize> = (jobs.iter())
                .filter(|(_, j)| matches!(j, Job::Doc(Matched::Create { .. })))
                .map(|(n, _)| *n)
                .collect();
            let linked = |n: usize| by_id.get(&n).into_iter().flatten().map(|(_, d)| *d);
            let waits = |n: usize, job: &Job| {
                let own = key(&inputs[n]);
                let freed = match (job, own.as_ref().and_then(|k| freeing.get(k))) {
                    (Job::Doc(Matched::Create { .. }), Some((to, ..))) => !done.contains(to),
                    _ => false,
                };
                freed
                    || linked(n).any(|d| !made_n.contains(&d) && !failed_n.contains(&d))
                    || inputs[n].refs.iter().any(|r| {
                        let k = (r.collection.clone(), r.slug.clone());
                        let renamed = r.rich && renaming.contains(&k) && own != Some(k.clone());
                        (creating.contains(&k) || renamed) && !done.contains(&k)
                    })
            };
            let (mut ready, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut jobs)
                .into_iter()
                .partition(|(n, j)| !waits(*n, j));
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
                        .chain(linked(n).filter(|d| pending.contains(d)))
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
                let (news, rest): (Vec<_>, Vec<_>) =
                    std::mem::take(&mut jobs).into_iter().partition(|(n, j)| {
                        matches!(j, Job::Doc(Matched::Create { .. })) && on_cycle(*n)
                    });
                // Renames linking each other's new slugs: each is written without the rich text
                // that waits, which is PATCHed once every slug is given.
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
            // Uploads before all: they're published before what links them (spec D13, R3).
            let rank = |(n, j): &(usize, Job)| match j {
                _ if inputs[*n].own.is_some() => -1,
                Job::Doc(Matched::Existing { stored, .. }) => {
                    if renames(w.site, &inputs[*n], stored) {
                        0
                    } else {
                        1
                    }
                }
                Job::Doc(_) => 2,
                Job::Links { .. } => 3,
            };
            ready.sort_by_key(rank);
            // With `--publish`, a document goes before an update that links it, so that one's
            // publish doesn't link a draft (spec D13, n5). Renames and the rest are one rank
            // here: only creates need renames first. A cycle's order is arbitrary.
            if publish {
                let ranks: Vec<i8> = (ready.iter())
                    .map(|j| match rank(j) {
                        0 => 1,
                        r => r,
                    })
                    .collect();
                ready = linked_first(site, &inputs, ready, &ranks);
            }
            for (n, job) in ready {
                let input = &mut inputs[n];
                place(input, w.ids);
                let k = key(input);
                match job {
                    Job::Doc(Matched::Existing {
                        id,
                        mut stored,
                        said,
                        updated_at,
                        ..
                    }) => {
                        // `_published` first: the top level is then written over it (spec D11).
                        let before = stored.clone();
                        if let Some(now) = w.restore(input, &id.to_string(), &before, false).await?
                        {
                            stored = now;
                        }
                        // Renames linking each other, or a new document that waits on this one:
                        // rich text naming a slug not given yet, and any link to a document not
                        // made yet, are written after, in a PATCH of just those fields.
                        let hold: HashSet<&str> = match cycle {
                            true => (input.refs.iter())
                                .filter(|r| {
                                    let to = (r.collection.clone(), r.slug.clone());
                                    ((r.rich && renaming.contains(&to)) || creating.contains(&to))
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
                                    draft: Some(before.clone()),
                                },
                            ));
                        }
                        if let Made::Whole(answer) = &made {
                            // Not written, it's as D6 read it, or as its file's replacement left
                            // it.
                            let at = (answer["updatedAt"].as_str())
                                .or(w.uploads.updated_at(id))
                                .unwrap_or(&updated_at);
                            let was = match answer.is_null() {
                                true => stored.get("publishedAt").unwrap_or(&Value::Null),
                                false => &answer["publishedAt"],
                            };
                            // A global never saved was made by this PATCH: it still sends
                            // `onlyFields`, as a matched document does.
                            let id = answer["id"].as_str().map_or(id.to_string(), str::to_owned);
                            let written = Some(answer).filter(|a| !a.is_null());
                            (w.publish(input, &id, at, was, false, Some(&before), written)).await?;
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
                            Made::Failed => {
                                lost.extend(k);
                                failed_n.insert(n);
                            }
                            Made::Whole(doc) => {
                                done.extend(k);
                                made_n.insert(n);
                                let (id, at) = (doc["id"].as_str(), doc["updatedAt"].as_str());
                                let (id, at) = (id.unwrap_or_default(), at.unwrap_or_default());
                                w.restore(input, id, &Map::new(), true).await?;
                                (w.publish(input, id, at, &doc["publishedAt"], true, None, None))
                                    .await?;
                            }
                            Made::Without { id, fields, said } => {
                                done.extend(k);
                                made_n.insert(n);
                                let diff = None;
                                jobs.push((
                                    n,
                                    Job::Links {
                                        id,
                                        fields,
                                        said,
                                        diff,
                                        draft: None,
                                    },
                                ));
                            }
                        }
                    }
                    Job::Doc(Matched::Failed(_) | Matched::Skipped(_)) => {
                        unreachable!("failed and skipped matches never wait")
                    }
                    Job::Links {
                        id,
                        fields,
                        said,
                        diff,
                        draft,
                    } => {
                        let created = diff.is_none();
                        if let Some(doc) = w.links(input, &id, &fields, said, diff).await? {
                            let at = doc["updatedAt"].as_str().unwrap_or_default();
                            if created {
                                w.restore(input, &id, &Map::new(), true).await?;
                            }
                            // A cycle's create is published after its links PATCH, with
                            // `onlyFields` like any document written twice.
                            let (draft, written) = (draft.as_ref(), Some(&doc));
                            (w.publish(input, &id, at, &doc["publishedAt"], false, draft, written))
                                .await?;
                        }
                    }
                }
            }
        }

        // Every upload a file the run wrote links is published, whether or not that file went
        // live (R3); one only failed files link isn't the run's (P2).
        let keys: Vec<ImageKey> = (w.images.iter())
            .filter(|(_, i)| i.own || i.by.iter().any(|f| !w.out.lost.contains(f)))
            .map(|(k, _)| k.clone())
            .collect();
        for k in keys {
            w.publish_image(&k).await?;
        }
        // Last, so a held document linking an upload by id finds it published.
        w.settle().await
    }
    .await;
    if let Err(f) = wrote {
        w.flush();
        return Err(f);
    }

    let publishing: Vec<String> = [
        (out.published, "published"),
        (out.publish_failed, "publish failed"),
        (out.unpublished, "not published"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{n} {what}"))
    .collect();
    let unpublished = match publishing.is_empty() {
        true => String::new(),
        false => format!("; {}", publishing.join(", ")),
    };
    let uploaded = match out.uploaded {
        0 => String::new(),
        1 => "; 1 upload".into(),
        n => format!("; {n} uploads"),
    };
    let skipped = match out.skipped {
        0 => String::new(),
        n => format!("; {n} skipped"),
    };
    out.line(&format!(
        "pushed {}: {} created, {} updated, {} unchanged, {} failed{uploaded}{unpublished}{skipped}",
        out.created + out.updated + out.unchanged + out.failed,
        out.created,
        out.updated,
        out.unchanged,
        out.failed
    ));
    Ok(match (out.failed, out.publish_failed) {
        (0, 0) => Exit::Ok,
        _ => Exit::Failed,
    })
}

/// An upload folder's `file` (spec D3): its document's input, read from its `sidecar` as
/// any `.json` is, or no fields without one; the file itself is what's uploaded.
fn read_upload(
    dir: &Path,
    site: &Site,
    collection: &str,
    file: &Path,
    sidecar: Option<&Path>,
) -> Result<Input, Vec<String>> {
    let mut side = file.as_os_str().to_owned();
    side.push(".json");
    let src = match sidecar {
        Some(sidecar) => files::read_text(dir, sidecar).map_err(|e| vec![e])?,
        None => "{}".into(),
    };
    let mut input = read_document(site, collection, Path::new(&side), &src)?;
    // The server sets these from the file; sent, it refuses them (spec D8).
    let shown = Path::new(&side).display().to_string();
    let published = input.published.iter().flat_map(|p| p.keys());
    let set: Vec<String> = (input.fields.keys().chain(published))
        .filter(|k| {
            SERVER_SET.contains(&k.as_str()) || ["url", "thumbnailURL"].contains(&k.as_str())
        })
        .map(|k| format!("`{k}` is set by the server from the file; remove it from {shown}"))
        .collect();
    if !set.is_empty() {
        return Err(set);
    }
    input.file = file.to_path_buf();
    input.locals.push(Local {
        at: String::new(),
        place: String::new(),
        path: file
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        alt: String::new(),
        spot: Spot::Own,
        targets: vec![collection.to_owned()],
        rich: None,
    });
    Ok(input)
}

/// Puts the id of each document this run made in place of its slug, where the file's
/// front matter links it.
pub(super) fn place(input: &mut Input, ids: &HashMap<Key, String>) {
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

/// The slug `stored` has, where `input` gives it a new one.
pub(super) fn old_slug(site: &Site, input: &Input, stored: &Map<String, Value>) -> Option<String> {
    let field = site
        .collections
        .get(&input.collection)?
        .schema
        .slug_field()?;
    let was = stored.get(&field.name)?.as_str()?;
    (Some(was) != input.slug.as_deref()).then(|| was.to_owned())
}

/// Whether `input` gives its `stored` document a new slug.
pub(super) fn renames(site: &Site, input: &Input, stored: &Map<String, Value>) -> bool {
    let r = site.collections.get(&input.collection);
    r.and_then(|r| r.schema.slug_field())
        .is_some_and(|f| stored.get(&f.name).and_then(Value::as_str) != input.slug.as_deref())
}

/// What a create left.
pub(super) enum Made {
    Failed,
    /// Written whole: the write's answer, null when nothing was sent (unchanged, or a dry
    /// run).
    Whole(Value),
    /// Made without these fields, its links, which wait for the rest of its cycle.
    Without {
        id: String,
        fields: Vec<String>,
        said: Option<String>,
    },
}

/// Writes one file's document at a time, and says so.
pub(super) struct Writer<'a> {
    client: &'a Client,
    site: &'a Site,
    dry_run: bool,
    /// `--publish`: each document with drafts is published after its write.
    publish: bool,
    /// A publish found the key's right gone: nothing more is published this run.
    scope_lost: bool,
    out: &'a mut Out,
    ids: &'a mut HashMap<Key, String>,
    /// What the run creates: a link to one is let through as the document path lets it.
    fresh: &'a HashSet<Key>,
    uploads: &'a Uploads,
    /// The uploads the run's files link or are, and by file, those each links.
    images: BTreeMap<ImageKey, Image>,
    linked: HashMap<PathBuf, Vec<ImageKey>>,
    /// Whether each upload has a published copy, once known.
    live: HashMap<ImageKey, bool>,
    /// A dry run's documents, by collection and slug and by collection and id: whether
    /// each has a published copy once the run has published it.
    went_live: HashMap<Key, bool>,
    /// The documents whose publish was refused for a link to a draft, in the order they
    /// were: their lines wait for [`Writer::settle`].
    waiting: Vec<Member>,
    /// What the run published, as [`Writer::names`] names each, in the order it went live.
    risen: Vec<Key>,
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
            // An upload folder's file is named by its id: its file says which it is.
            match input.own {
                Some(_) => self.out.line(&format!("= {name} ({file})")),
                None => self.out.line(&format!("= {name}")),
            }
            self.out.unchanged += 1;
            return Ok(Made::Whole(Value::Null));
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
        // Everything that differs may be held (it can't be for a rename, whose slug is
        // never held): then there's nothing to send yet.
        let sent = match now.is_empty() {
            true => Ok(Value::Null),
            false => self.send(Method::PATCH, &path, &body).await?,
        };
        let answer = match sent {
            Ok(answer) => answer,
            Err((_, why)) => {
                self.out.fail(&file, &why);
                return Ok(Made::Failed);
            }
        };
        if !held.is_empty() {
            return Ok(Made::Without {
                id: id.to_string(),
                fields: held,
                said: Some(diff.join(", ")),
            });
        }
        if global && id.is_nil() {
            let name = padded(&name, self.out.create_width);
            self.out.line(&format!("+ create {name} ({file})"));
            self.out.created += 1;
        } else {
            self.out
                .line(&format!("~ update {name}: {}", diff.join(", ")));
            self.out.updated += 1;
        }
        Ok(Made::Whole(answer))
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
        if input.own.is_some() {
            return self.made(input).await;
        }
        let file = input.file.to_string_lossy();
        let r = self.remote(input);
        let mut body = input.fields.clone();
        let mut left_out = Vec::new();
        if link_free {
            // A link by id inside a group or a list, too.
            let by_id: HashSet<String> = (id_links(self.site, input).map(|(f, ..)| f)).collect();
            let fields = r.schema.data();
            body.retain(|k, _| {
                let link = fields.iter().find(|f| &f.name == k).is_some_and(|f| {
                    matches!(
                        f.kind,
                        FieldKind::RichText { .. }
                            | FieldKind::Relationship { .. }
                            | FieldKind::Upload { .. }
                    )
                }) || input.refs.iter().any(|r| r.at.split('.').next() == Some(k))
                    || by_id.contains(k);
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
        Ok(Made::Whole(doc))
    }

    /// An upload folder's file uploaded this run, which made its document with every
    /// field but its links (spec D3, D7): those are PATCHed now. The `+ upload` line said
    /// it.
    async fn made(&mut self, input: &Input) -> Result<Made, Fatal> {
        let (id, r) = (
            input.own.map(|o| o.0).unwrap_or_default(),
            self.remote(input),
        );
        if self.dry_run {
            self.out.created += 1;
            return Ok(Made::Whole(Value::Null));
        }
        let file = input.file.to_string_lossy();
        let path = format!("api/{}/{id}", client::segment(&input.collection)?);
        let doc = match find(self.client, &format!("{path}?depth=0{}", draft_param(r))).await {
            Ok(Some(doc)) => doc,
            Ok(None) => Value::Null,
            Err(Why::File(why)) => {
                self.out.fail(&file, &[why]);
                return Ok(Made::Failed);
            }
            Err(Why::Stop(f)) => return Err(f),
        };
        let Value::Object(stored) = &doc else {
            let why = format!("uploaded {id}, but this key can't read it back");
            self.out.fail(&file, &[why]);
            return Ok(Made::Failed);
        };
        let ids = &*self.ids;
        let id_of = |c: &str, s: &str| ids.get(&(c.to_owned(), s.to_owned())).cloned();
        let diff = differing(&r.schema, stored, &input.fields, &id_of);
        if diff.is_empty() {
            self.out.created += 1;
            return Ok(Made::Whole(doc));
        }
        let refused = refused(r, &input.fields, &diff, "update");
        if !refused.is_empty() {
            self.out.fail(&file, &refused);
            return Ok(Made::Failed);
        }
        let body = (diff.iter()).map(|k| (k.clone(), input.fields[k].clone()));
        let body = Value::Object(body.collect());
        match self
            .send(Method::PATCH, &format!("{path}?skipUnchanged=true"), &body)
            .await?
        {
            Ok(doc) => {
                self.out.created += 1;
                Ok(Made::Whole(doc))
            }
            Err((_, why)) => {
                self.out.fail(&file, &why);
                Ok(Made::Failed)
            }
        }
    }

    /// PATCHes the links a cycle left out of the create, or update (`diff`), of `id`: the
    /// answer, once written.
    async fn links(
        &mut self,
        input: &Input,
        id: &str,
        fields: &[String],
        said: Option<String>,
        diff: Option<Vec<String>>,
    ) -> Result<Option<Value>, Fatal> {
        let refused = refused(self.remote(input), &input.fields, fields, "update");
        if !refused.is_empty() {
            self.out.fail(&input.file.to_string_lossy(), &refused);
            return Ok(None);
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
        let doc = match (self.send(Method::PATCH, &path, &body).await?, diff) {
            (Ok(doc), Some(diff)) => {
                let name = name(input, id);
                self.out
                    .line(&format!("~ update {name}: {}", diff.join(", ")));
                self.out.updated += 1;
                doc
            }
            (Ok(doc), None) => {
                self.created(input, said);
                doc
            }
            (Err((_, mut why)), _) => {
                why.push(CYCLE.into());
                self.out.fail(&input.file.to_string_lossy(), &why);
                return Ok(None);
            }
        };
        Ok(Some(doc))
    }

    /// The collection and id [`publish_one`] takes for the document `id` of `input`.
    fn target(&self, input: &Input, id: &str) -> (String, Uuid) {
        match input.collection.as_str() {
            "globals" => (
                format!("globals/{}", self.remote(input).schema.slug),
                Uuid::nil(),
            ),
            c => (c.to_owned(), Uuid::try_parse(id).unwrap_or_default()),
        }
    }

    /// With `--publish`, publishes the document `id` of `input`, just written (or found
    /// unchanged) with `updated_at`, and published at `published_at` then; one `created`
    /// this run is publishable outright, so it's sent without `onlyFields` (spec D13).
    /// Collections without drafts are live already, and a file with `_published` says
    /// what's live itself. `draft` is the draft as read and `written` the write's answer,
    /// where there was one. A dry run forecasts from `draft`.
    #[allow(clippy::too_many_arguments)]
    async fn publish(
        &mut self,
        input: &Input,
        id: &str,
        updated_at: &str,
        published_at: &Value,
        created: bool,
        draft: Option<&Map<String, Value>>,
        written: Option<&Value>,
    ) -> Result<(), Fatal> {
        let r = self.remote(input);
        if !self.publish || !r.schema.drafts() || input.published.is_some() {
            return Ok(());
        }
        if self.scope_lost {
            self.out.unpublished += 1;
            return Ok(());
        }
        let name = name(input, id);
        let (c, id) = self.target(input, id);
        // Its images go first: a publish can't link a document with no published copy.
        let held = self.gate(input).await?;
        let skip = match (input.status, held) {
            (Some(Status::Draft), _) => Some(Published::Skipped(
                "not published; its file says `_status: draft`".into(),
            )),
            (_, Some(image)) => Some(Published::Skipped(format!(
                "not published; its image {image} isn't published"
            ))),
            _ if created => None,
            _ => scheduled(self.client, &c, id).await?,
        };
        // What the file sets; for an upload, also what its file's bytes set, and an alt
        // text a post gave it (spec D13, P2).
        let mut only: Vec<String> = input.fields.keys().cloned().collect();
        let hash = self.uploads.hash_of(&input.file);
        let own = input.own.map(|(own, _)| image_key(&c, own, hash));
        let image = own.as_ref().and_then(|k| self.images.get(k));
        // A dry run's file to replace: judged as the run will, holding the local bytes.
        let replace = hash.filter(|_| image.is_some_and(|i| self.dry_run && i.replaced));
        let mut stale = false;
        if let Some(image) = image.filter(|_| skip.is_none() && !created) {
            match copy(self.client, &c, id, true).await? {
                Ok(now) => {
                    let mut now = now.unwrap_or_default();
                    if replace.is_some() {
                        now = as_replaced(now, replace, None);
                    }
                    only.extend(extras(image, hash, &now, &self.out.lost));
                    // Its file replaced, it's published by the replacement's `updatedAt`,
                    // not the one read: an editor's edit in between shows only here (D13a).
                    if image.replaced && !self.dry_run {
                        let ids = &*self.ids;
                        let id_of =
                            |c: &str, s: &str| ids.get(&(c.to_owned(), s.to_owned())).cloned();
                        let r = self.remote(input);
                        stale = !differing(&r.schema, &now, &input.fields, &id_of).is_empty();
                    }
                }
                Err(why) => {
                    self.report(input, &name, Published::Failed(why), "");
                    return Ok(());
                }
            }
        }
        let skip = skip.or(stale.then_some(Published::Stale));
        // What it links, by slug and by id: where, collection, and slug or id.
        let by_slug =
            (input.refs.iter()).map(|r| (r.at.clone(), r.collection.clone(), r.slug.clone()));
        let by_id = id_links(self.site, input).map(|(f, c, id)| (f, c, id.to_string()));
        let links: Vec<(String, String, String)> = by_slug.chain(by_id).collect();
        let mut body = Value::Null;
        let done = match skip {
            Some(skip) => Some(skip),
            None if self.dry_run => {
                let only = (only.as_slice(), replace);
                match self.forecast(input, &c, id, created, draft, only).await? {
                    Some(Published::Done) => Some(self.held_by_links(links.clone()).await?),
                    other => other,
                }
            }
            None => self.check(input, &c, id, written).await?,
        };
        let done = match done {
            Some(done) => done,
            None => {
                body = json!({"updatedAt": updated_at, "skipUnchanged": true});
                if !created {
                    let fields = self.remote(input).schema.data();
                    body["onlyFields"] = only_paths(fields, &input.fields, &only).into();
                }
                publish_one(self.client, &c, id, &body, published_at).await?
            }
        };
        if let Some(own) = &own {
            let live = done == Published::Done || !published_at.is_null();
            self.live.insert(own.clone(), live);
        }
        let live = matches!(done, Published::Done | Published::Same) || !published_at.is_null();
        self.went(input, &id.to_string(), live);
        let names = self.names(input, &id.to_string());
        if let Published::Linked { why, entry } = done {
            // Its line waits: the draft it links may be on a loop of links with it, and
            // go live with it once every other publish is done (spec D5).
            let r = self.remote(input);
            self.waiting.push(Member {
                drafts: r.drafts,
                slug: r.schema.slug.clone(),
                file: input.file.to_string_lossy().into_owned(),
                name,
                c,
                id,
                why,
                entry,
                body,
                published_at: published_at.clone(),
                names,
                links,
                own,
                loops: false,
                since: self.risen.len(),
                said: false,
            });
            return Ok(());
        }
        if done == Published::Done {
            self.risen.extend(names);
        }
        let how = if self.dry_run { " (forecast)" } else { "" };
        self.report(input, &name, done, how);
        Ok(())
    }

    /// Publishes each upload `input` links that isn't yet, once a run (spec D13, R3): the
    /// first of them that still has no published copy, if one doesn't.
    async fn gate(&mut self, input: &Input) -> Result<Option<String>, Fatal> {
        let keys = self.linked.get(&input.file).cloned().unwrap_or_default();
        let mut held = None;
        for k in keys {
            self.publish_image(&k).await?;
            let image = &self.images[&k];
            let id = image.id;
            // A dry run's new upload: forecast as published once the run has published it.
            // An upload folder's file not published yet (its document waits for a link)
            // holds the post, as its new draft does in the real run.
            if id.is_nil() {
                let drafts = self.site.collections[&k.0].schema.drafts();
                let live = self.live.get(&k).copied().unwrap_or(!drafts);
                if !live && held.is_none() {
                    held = Some(image.rel.to_string_lossy().into_owned());
                }
                continue;
            }
            let live = match self.live.get(&k) {
                Some(live) => *live,
                None if !self.site.collections[&k.0].schema.drafts() => true,
                None => matches!(live(self.client, &k.0, id).await?, Ok(Some(_))),
            };
            self.live.insert(k.clone(), live);
            if !live && held.is_none() {
                held = Some(format!("{}/{id}", k.0));
            }
        }
        Ok(held)
    }

    /// With `--publish`, publishes the upload `key` the run links, once, unless it's an
    /// upload folder's file of the run, which its document's publish covers. One uploaded
    /// this run is publishable outright; another only in its sidecar's fields and what its
    /// file sets (spec D13, P2).
    pub(super) async fn publish_image(&mut self, key: &ImageKey) -> Result<(), Fatal> {
        let Some(image) = self.images.get(key) else {
            return Ok(());
        };
        if !self.publish || image.own || self.live.contains_key(key) {
            return Ok(());
        }
        let r = &self.site.collections[&key.0];
        if !r.schema.drafts() {
            self.live.insert(key.clone(), true);
            return Ok(());
        }
        self.live.insert(key.clone(), false);
        if self.scope_lost {
            self.out.unpublished += 1;
            return Ok(());
        }
        let (c, id, created) = (key.0.as_str(), image.id, image.created);
        let file = image.rel.to_string_lossy().into_owned();
        let hash = self.uploads.hash_of(&image.rel);
        let name = match id.is_nil() {
            true => file.clone(),
            false => format!("{c}/{id}"),
        };
        let how = if self.dry_run { " (forecast)" } else { "" };
        // Its sidecar, read as its document is: `_status: draft` keeps it a draft, and
        // `_published` says what's live itself, as for a document (spec D13, P2).
        let side = match image.sidecar.clone() {
            None => None,
            Some(fields) => match self.sidecar(c, &image.rel, fields).await? {
                Ok(side) => Some(side),
                Err(why) => {
                    self.say(r.drafts, c, &file, &name, Published::Failed(why), how);
                    return Ok(());
                }
            },
        };
        let image = &self.images[key];
        let draft = side
            .as_ref()
            .is_some_and(|s| s.0.status == Some(Status::Draft));
        if side.as_ref().is_some_and(|s| s.0.published.is_some()) || draft {
            // Its posts are held only while it has no published copy.
            let had = !id.is_nil() && matches!(live(self.client, c, id).await?, Ok(Some(_)));
            self.live.insert(key.clone(), had);
            if draft {
                let why = "not published; its file says `_status: draft`".to_owned();
                self.say(r.drafts, c, &file, &name, Published::Skipped(why), how);
            }
            return Ok(());
        }
        let done = match (created, self.dry_run) {
            (true, true) => Published::Done,
            (true, false) => match self.uploads.updated_at(id) {
                Some(at) => {
                    let body = json!({"updatedAt": at, "skipUnchanged": true});
                    publish_one(self.client, c, id, &body, &Value::Null).await?
                }
                // Never sent without one: that would skip the guard against an editor's edit.
                None => Published::Failed(format!(
                    "{c}/{id} was uploaded, but the server's answer had no updatedAt to publish it by; publish it by hand"
                )),
            },
            // shortcut: up to 3 GETs an upload (draft, schedule, live) in --publish, one at a
            // time; batch them if publishing many images is slow
            (false, _) => match copy(self.client, c, id, true).await? {
                Err(why) => Published::Failed(why),
                Ok(None) => Published::Failed(format!("{c}/{id} went away while pushing")),
                Ok(Some(draft)) => {
                    let field = |k: &str| draft.get(k).cloned().unwrap_or_default();
                    let (at, was) = (field("updatedAt"), field("publishedAt"));
                    let had = !was.is_null();
                    self.live.insert(key.clone(), had);
                    // The run replaces the file before it publishes.
                    let replace = hash.filter(|_| self.dry_run && image.replaced);
                    let draft = match replace {
                        Some(_) => as_replaced(draft, replace, None),
                        None => draft,
                    };
                    // A sidecar this run didn't write: its fields are the run's to publish
                    // only where the draft holds them, compared as stored (spec P2, D6).
                    let (mut only, mut differ) = (Vec::new(), Vec::new());
                    if let Some((side, found)) = &side {
                        let ids = &*self.ids;
                        let id_of = |c: &str, s: &str| {
                            let k = (c.to_owned(), s.to_owned());
                            ids.get(&k).or(found.get(&k)).cloned()
                        };
                        differ = differing(&r.schema, &draft, &side.fields, &id_of);
                        only = (side.fields.keys())
                            .filter(|k| !differ.contains(k))
                            .cloned()
                            .collect();
                    }
                    only.extend(extras(image, hash, &draft, &self.out.lost));
                    let held = match differ.is_empty() {
                        true => scheduled(self.client, c, id).await?,
                        false => Some(Published::Outside {
                            named: differ,
                            hidden: false,
                        }),
                    };
                    match held {
                        Some(held) => held,
                        None if self.dry_run => match live(self.client, c, id).await? {
                            Ok(live) => {
                                let draft = match replace {
                                    Some(_) => as_replaced(draft, replace, live.as_ref()),
                                    None => draft,
                                };
                                let all = forecast_changes(r, &draft, live.as_ref(), replace);
                                let named: Vec<String> = (all.iter())
                                    .filter(|f| !only.contains(f))
                                    .cloned()
                                    .collect();
                                match (named.is_empty(), all.is_empty() && had) {
                                    (false, _) => Published::Outside {
                                        named,
                                        hidden: false,
                                    },
                                    (true, true) => Published::Same,
                                    (true, false) => Published::Done,
                                }
                            }
                            Err(why) => Published::Failed(why),
                        },
                        None => {
                            let body =
                                json!({"updatedAt": at, "skipUnchanged": true, "onlyFields": only});
                            publish_one(self.client, c, id, &body, &was).await?
                        }
                    }
                }
            },
        };
        if done == Published::Done {
            self.live.insert(key.clone(), true);
            // A held document may link it by id, outside its gate.
            self.risen.push((c.to_owned(), id.to_string()));
        }
        self.say(r.drafts, c, &file, &name, done, how);
        Ok(())
    }

    /// The sidecar beside `rel`, an upload in `c` this run doesn't push, from its `fields`
    /// as read: checked as its document would be, each link by slug looked up unless this
    /// run knows or creates it; with every slug found. Why not, where it can't be read so.
    async fn sidecar(
        &self,
        c: &str,
        rel: &Path,
        fields: Map<String, Value>,
    ) -> Result<Result<(Input, HashMap<Key, String>), String>, Fatal> {
        let mut path = rel.as_os_str().to_owned();
        path.push(".json");
        let path = PathBuf::from(path);
        let shown = path.display().to_string();
        let src = Value::Object(fields).to_string();
        let mut side = match read_document(self.site, c, &path, &src) {
            Ok(side) => side,
            Err(errors) => return Ok(Err(format!("{shown}: {}", errors.join("; ")))),
        };
        if side.refs.is_empty() {
            return Ok(Ok((side, HashMap::new())));
        }
        // One the run creates may not be made yet (or ever, in a dry run): let through,
        // it then compares as unknown, an edit the draft can't hold yet.
        let known: HashSet<Key> = self.ids.keys().chain(self.fresh).cloned().collect();
        let one = std::slice::from_mut(&mut side);
        let (failures, found) = resolve_refs(self.client, self.site, one, &known, &known).await?;
        if let Some(why) = failures.into_iter().flatten().next() {
            return Ok(Err(format!("{shown}: {why}")));
        }
        place(&mut side, self.ids);
        Ok(Ok((side, found)))
    }

    /// What holds a real publish back before it's sent, `None` when nothing does: a field
    /// the file sets that the write's answer (`written`) holds differently: an editor
    /// changed it between read and write, and publishing would ship their value under the
    /// file's name (D13a, amended). A group's subfield the file leaves out is the server's
    /// to judge: `onlyFields` names the subfields the file sets.
    async fn check(
        &mut self,
        input: &Input,
        c: &str,
        id: Uuid,
        written: Option<&Value>,
    ) -> Result<Option<Published>, Fatal> {
        // The write's answer is populated, so the draft is read back as D6 reads it. A key
        // that can't read drafts can't tell; the `updatedAt` guard is all it has.
        if written.is_some_and(|w| !w.is_null()) && self.remote(input).drafts {
            let now = match copy(self.client, c, id, true).await? {
                Ok(now) => now.unwrap_or_default(),
                Err(why) => return Ok(Some(Published::Failed(why))),
            };
            let r = self.remote(input);
            let ids = &*self.ids;
            let id_of = |c: &str, s: &str| ids.get(&(c.to_owned(), s.to_owned())).cloned();
            if !differing(&r.schema, &now, &input.fields, &id_of).is_empty() {
                return Ok(Some(Published::Stale));
            }
        }
        Ok(None)
    }

    /// What publishing `input`'s document would do, by the server's rule on what the key
    /// reads (spec D13): every field outside the file that differs from the published copy
    /// blocks it, and so does a subfield a group in the file leaves out. `draft` is the
    /// draft as read; one `created` this run is publishable.
    async fn forecast(
        &mut self,
        input: &Input,
        c: &str,
        id: Uuid,
        created: bool,
        draft: Option<&Map<String, Value>>,
        (only, replace): (&[String], Option<&str>),
    ) -> Result<Option<Published>, Fatal> {
        if created {
            return Ok(Some(Published::Done));
        }
        let live = match live(self.client, c, id).await? {
            Ok(live) => live,
            Err(why) => return Ok(Some(Published::Failed(why))),
        };
        let r = self.remote(input);
        let mut draft = draft.cloned().unwrap_or_default();
        if replace.is_some() {
            draft = as_replaced(draft, replace, live.as_ref());
        }
        let changes = forecast_changes(r, &draft, live.as_ref(), replace);
        // Another file than the live copy's goes live whatever the fields say.
        let file = changes.iter().any(|f| f == "storedSha256");
        // No creator to judge a `$user.id` default by (the API doesn't show the key's
        // user): such a field can't be judged here, so it's left to the real publish.
        let fields = r.schema.data();
        let caller = |f: &String| (fields.iter()).any(|d| &d.name == f && d.defaults_to_caller());
        let mut named: Vec<String> = (changes.into_iter())
            .filter(|f| !only.contains(f) && !caller(f))
            .collect();
        named.extend(left_out(fields, &input.fields, &draft, live.as_ref()));
        if !named.is_empty() {
            return Ok(Some(Published::Outside {
                named,
                hidden: false,
            }));
        }
        let ids = &*self.ids;
        let id_of = |c: &str, s: &str| ids.get(&(c.to_owned(), s.to_owned())).cloned();
        let live = live.unwrap_or_default();
        Ok(Some(
            match !file && differing(&r.schema, &live, &input.fields, &id_of).is_empty() {
                true => Published::Same,
                false => Published::Done,
            },
        ))
    }

    /// A dry run's record of whether `input`'s document `id` has a published copy once the
    /// run has published it, by slug and by id: a dry run's create, which has the nil id,
    /// also by the file's id where the server takes it (the create sends it).
    fn went(&mut self, input: &Input, id: &str, live: bool) {
        if !self.dry_run {
            return;
        }
        for key in self.names(input, id) {
            self.went_live.insert(key, live);
        }
    }

    /// What links name `input`'s document `id` by: its slug and its id, and a dry run's
    /// create also by the file's id where the server takes it (the create sends it).
    fn names(&self, input: &Input, id: &str) -> Vec<Key> {
        // Only a create has no id here; a document matched by slug keeps its own.
        let create = id.parse::<Uuid>().is_ok_and(|id| id.is_nil());
        let own = input.id.filter(|_| create && self.site.allow_id_on_create);
        (input.slug.iter().cloned())
            .chain([id.to_owned()])
            .chain(own.map(|i| i.to_string()))
            .map(|name| (input.collection.clone(), name))
            .collect()
    }

    /// A dry run's forecast of the server's rule on links (n5): `Done`, unless one of
    /// `links` (where it is, collection, and slug or id) names a document with no published
    /// copy once the run has published what it does.
    /// Uploads are the gate's to judge; a server error reading one is left to the real run.
    async fn held_by_links(
        &mut self,
        links: Vec<(String, String, String)>,
    ) -> Result<Published, Fatal> {
        let mut fields: Vec<String> = Vec::new();
        for (at, c, name) in links {
            let field = at.split('.').next().unwrap_or_default().to_owned();
            let to = self.site.collections.get(&c);
            if fields.contains(&field)
                || !to.is_some_and(|r| r.schema.drafts() && r.schema.upload.is_none())
            {
                continue;
            }
            let key = (c.clone(), name.clone());
            let live = match self.went_live.get(&key) {
                Some(live) => *live,
                None => {
                    let id = Uuid::try_parse(&name).ok();
                    match id.or_else(|| self.ids.get(&key).and_then(|i| i.parse().ok())) {
                        Some(id) => !matches!(live(self.client, &c, id).await?, Ok(None)),
                        // Not here, and not made by this run: the server would refuse it.
                        None => false,
                    }
                }
            };
            if !live {
                fields.push(field);
            }
        }
        if fields.is_empty() {
            return Ok(Published::Done);
        }
        fields.sort_unstable();
        // A dry run sends nothing, so there's no entry to keep.
        Ok(Published::Linked {
            why: format!(
                "not published; {} links to a document that isn't published",
                self.client.their_words(&fields.join(", "))
            ),
            entry: Value::Null,
        })
    }

    /// A `.json` file's `_published` (spec D11): when it differs from the server's published
    /// copy of the document `id` (m9), written to the draft and published with the
    /// `updatedAt` of that write and `_published`'s keys as `onlyFields`. `back` is for a
    /// document this run made: no `onlyFields`, and the top level is then written to the
    /// draft again. Without it, the draft the restore left (on a dry run, `_published` over
    /// `draft`) is returned for the caller's write of the top level to compare with.
    /// Without `--publish`, a note.
    async fn restore(
        &mut self,
        input: &Input,
        id: &str,
        draft: &Map<String, Value>,
        back: bool,
    ) -> Result<Option<Map<String, Value>>, Fatal> {
        let Some(published) = &input.published else {
            return Ok(None);
        };
        let name = name(input, id);
        let (c, uuid) = self.target(input, id);
        let global = input.collection == "globals";
        // A document not made yet (a dry run's create) has no published copy.
        let live = match global || !uuid.is_nil() {
            true => match live(self.client, &c, uuid).await? {
                Ok(live) => live,
                Err(why) => {
                    self.report(input, &name, Published::Failed(why), "");
                    return Ok(None);
                }
            },
            false => None,
        };
        // Live as it is, unless the restore below is forecast.
        self.went(input, &uuid.to_string(), live.is_some());
        let r = self.remote(input);
        let ids = &*self.ids;
        let id_of = |c: &str, s: &str| ids.get(&(c.to_owned(), s.to_owned())).cloned();
        let copy = live.clone().unwrap_or_default();
        if differing(&r.schema, &copy, published, &id_of).is_empty() {
            return Ok(None);
        }
        if !self.publish {
            self.out.note(&format!(
                "! {name}: _published not restored; push with --publish"
            ));
            self.out.unpublished += 1;
            return Ok(None);
        }
        if self.scope_lost {
            self.out.unpublished += 1;
            return Ok(None);
        }
        // Its images first, as for any publish (spec R3). Nothing is held back by them:
        // `_published` links by id, and the server's 422 on an unpublished link is the
        // `!` line for it (n5).
        self.gate(input).await?;
        let keys: Vec<String> = published.keys().cloned().collect();
        let refused = refused(self.remote(input), published, &keys, "update");
        if !refused.is_empty() {
            self.report(input, &name, Published::Failed(refused.join("; ")), "");
            return Ok(None);
        }
        // An editor's schedule wins over CI here too (m5): nothing restored, and the top
        // level is still written by the caller.
        if !back && let Some(held) = scheduled(self.client, &c, uuid).await? {
            self.report(input, &name, held, "");
            return Ok(None);
        }
        // What the server's `onlyFields` check would refuse, where the key sees it: refused
        // here, before any write, so a blocked restore doesn't rewrite the draft on every
        // push. A field the key can't read is left to the server's 409.
        if !back {
            let fields = self.remote(input).schema.data();
            let caller =
                |f: &String| (fields.iter()).any(|d| &d.name == f && d.defaults_to_caller());
            let mut outside: Vec<String> = changes(fields, draft, live.as_ref())
                .into_iter()
                .filter(|f| !published.contains_key(f) && !caller(f))
                .collect();
            // The PATCH merges groups: a subfield `_published` leaves out keeps the draft's
            // value, which would go live with it unless it's live already.
            outside.extend(left_out(fields, published, draft, live.as_ref()));
            if !outside.is_empty() {
                self.out.note(&format!(
                    "! {name}: _published not restored; the draft differs from the published copy outside it ({})",
                    outside.join(", ")
                ));
                self.out.unpublished += 1;
                return Ok(None);
            }
        }
        if self.dry_run {
            // `_published` links by id; what goes live is all of it (spec D11, n5).
            let fields = &self.remote(input).schema.fields;
            let links = (tachyon_core::validate::relations(fields, published).into_iter())
                .map(|l| (l.path, l.relation_to, l.id.to_string()))
                .collect();
            match self.held_by_links(links).await? {
                Published::Done => {
                    self.out
                        .line(&format!("^ publish {name} (_published, forecast)"));
                    self.out.published += 1;
                    self.went(input, &uuid.to_string(), true);
                    self.risen.extend(self.names(input, &uuid.to_string()));
                }
                held => self.report(input, &name, held, ""),
            }
            // As the real run leaves it, groups merged as the server merges them: for the top
            // level's line to compare with.
            let fields = self.remote(input).schema.data();
            let now = tachyon_core::merged(fields, &Value::Object(published.clone()), Some(draft));
            return Ok(Some(now));
        }
        let r = self.remote(input);
        let path = match global {
            true => format!(
                "api/globals/{}?skipUnchanged=true",
                client::segment(&r.schema.slug)?
            ),
            false => format!(
                "api/{}/{uuid}?skipUnchanged=true",
                client::segment(&input.collection)?
            ),
        };
        let mut body = published.clone();
        // A document this run made has the file's top level in its draft: a field
        // `_published` lacks goes live empty, and the write-back below gives it back. The
        // slug names the document, so it stays.
        if back {
            let slug = r.schema.slug_field().map(|f| f.name.clone());
            for k in input.fields.keys() {
                if !body.contains_key(k) && Some(k) != slug.as_ref() {
                    body.insert(k.clone(), Value::Null);
                }
            }
        }
        let body = Value::Object(body);
        let now = match self.send(Method::PATCH, &path, &body).await? {
            Ok(Value::Object(now)) => now,
            Ok(_) => {
                let why = format!("PATCH /{} answered without a document", route(&path));
                self.report(input, &name, Published::Failed(why), "");
                return Ok(None);
            }
            Err((_, why)) => {
                self.report(
                    input,
                    &name,
                    Published::Failed(joined(self.client, &why)),
                    "",
                );
                return Ok(None);
            }
        };
        let field = |k: &str| now.get(k).cloned().unwrap_or_default();
        let mut body = json!({"updatedAt": field("updatedAt"), "skipUnchanged": true});
        // Only what `_published` says goes live: an edit anywhere else, a field it leaves out
        // or one the key can't read, makes the server refuse (spec D11, amended q8). A
        // document this run made has no one else's edits.
        if !back {
            let fields = self.remote(input).schema.data();
            body["onlyFields"] = only_paths(fields, published, &keys).into();
        }
        let done = match publish_one(self.client, &c, uuid, &body, &field("publishedAt")).await? {
            Published::Outside { named, hidden } => Published::Skipped(format!(
                "_published not restored; the draft differs from the published copy outside it ({})",
                outside_list(&named, hidden)
            )),
            done => done,
        };
        if done == Published::Done {
            self.risen.extend(self.names(input, &uuid.to_string()));
        }
        self.report(input, &name, done, " (_published)");
        // The answer is populated: the draft is read back as D6 reads it, so a link doesn't
        // read as changed.
        let now = match publishing::copy(self.client, &c, uuid, true).await? {
            Ok(Some(back)) => back,
            _ => now,
        };
        if !back {
            return Ok(Some(now));
        }
        let r = self.remote(input);
        let ids = &*self.ids;
        let id_of = |c: &str, s: &str| ids.get(&(c.to_owned(), s.to_owned())).cloned();
        let diff = differing(&r.schema, &now, &input.fields, &id_of);
        if diff.is_empty() {
            return Ok(None);
        }
        let body = Value::Object(
            (diff.iter())
                .map(|k| (k.clone(), input.fields[k].clone()))
                .collect(),
        );
        if let Err((_, why)) = self.send(Method::PATCH, &path, &body).await? {
            self.out.fail(&input.file.to_string_lossy(), &why);
        }
        Ok(None)
    }

    /// Says what a publish of `input`'s document `name` did, and counts it; `how` follows
    /// the `^` line.
    fn report(&mut self, input: &Input, name: &str, done: Published, how: &str) {
        let r = self.remote(input);
        let (drafts, slug) = (r.drafts, r.schema.slug.clone());
        self.say(
            drafts,
            &slug,
            &input.file.to_string_lossy(),
            name,
            done,
            how,
        );
    }

    /// Says what a publish of the document `name` in `slug`, from `file`, did, and counts
    /// it; `drafts` is whether the key reads its drafts.
    fn say(
        &mut self,
        drafts: bool,
        slug: &str,
        file: &str,
        name: &str,
        done: Published,
        how: &str,
    ) {
        match done {
            Published::Done => {
                self.out.line(&format!("^ publish {name}{how}"));
                self.out.published += 1;
            }
            Published::Same => {}
            Published::Skipped(why) | Published::Linked { why, .. } => {
                self.out.note(&format!("! {name}: {why}"));
                self.out.unpublished += 1;
            }
            // Hidden fields only: that may be the file's own edit, so it isn't called the
            // editor's.
            Published::Outside { named, .. } if named.is_empty() => {
                let why = "not published; the draft has edits in fields this key can't read";
                self.out.note(&format!("! {name}: {why}"));
                self.out.unpublished += 1;
            }
            // Either side may hold the edit: an editor's in the draft, or a sidecar this run
            // doesn't push.
            Published::Outside { named, hidden } => {
                let why = format!(
                    "not published; the draft and your files differ on {}",
                    outside_list(&named, hidden)
                );
                self.out.note(&format!("! {name}: {why}"));
                self.out.unpublished += 1;
            }
            // The `updatedAt` sent was the published copy's: a key that can't read drafts
            // can't tell a draft changed while pushing from one it never saw.
            Published::Stale => {
                let why = match drafts {
                    true => STALE_SKIP,
                    false => "not published; this key can't read the draft to check it",
                };
                self.out.note(&format!("! {name}: {why}"));
                self.out.unpublished += 1;
            }
            Published::Failed(why) => {
                eprintln!("{}", shown(&format!("✗ {file}: {why}")));
                self.out.publish_failed += 1;
            }
            Published::ScopeLost => {
                eprintln!(
                    "{}",
                    shown(&format!(
                        "✗ {file}: this key can't publish in {slug} any more; nothing more is published this run"
                    ))
                );
                self.out.publish_failed += 1;
                self.scope_lost = true;
            }
        }
    }

    fn created(&mut self, input: &Input, said: Option<String>) {
        let name = name(input, &input.id.map(|i| i.to_string()).unwrap_or_default());
        let file = input.file.to_string_lossy();
        self.out.line(&match said {
            Some(s) => format!("+ create {name} ({s})"),
            None => format!("+ create {} ({file})", padded(&name, self.out.create_width)),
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
                    self.client
                        .their_words(&match e["path"].as_str().unwrap_or_default() {
                            "" => message.to_owned(),
                            p => format!("{p}: {message}"),
                        })
                });
                Ok(Err((422, errors.collect())))
            }
            Err(e) => {
                let status = match &e {
                    Failure::Status { status, .. } => *status,
                    Failure::Stopped(_) | Failure::TooBig | Failure::Unsent(_) => 0,
                };
                match failed(self.client, method.as_str(), path, e) {
                    Why::Stop(f) => Err(f),
                    Why::File(why) => Ok(Err((status, vec![why]))),
                }
            }
        }
    }
}

/// The most documents one batch publish may name; a loop through more isn't sent.
const MAX_BATCH: usize = 100;

/// A document whose publish was refused for a link to a draft (spec D5): what its line
/// needs, what a batch or a second single publish sends, and what it links.
pub(super) struct Member {
    drafts: bool,
    /// Its collection's slug, for a lost scope's line.
    slug: String,
    file: String,
    name: String,
    /// Its collection and id, as [`publish_one`] takes them.
    c: String,
    id: Uuid,
    /// The `!` line it keeps when it doesn't go live.
    why: String,
    /// What a batch sends for it: `updatedAt` and `onlyFields` only.
    entry: Value,
    /// What its single publish sent.
    body: Value,
    published_at: Value,
    names: Vec<Key>,
    /// What it links: where, collection, and slug or id.
    links: Vec<(String, String, String)>,
    own: Option<ImageKey>,
    /// Whether it links itself.
    loops: bool,
    /// How much of [`Writer::risen`] had gone live when it was refused.
    since: usize,
    /// Whether its line is said.
    said: bool,
}

/// What a batch publish's answer says.
enum Sent {
    Live,
    /// The entries it names, by their place in the batch.
    Refused(Vec<usize>),
    /// Nothing to go on: every member keeps its line.
    Kept,
    /// The key can't publish the member at this place any more.
    Lost(usize),
    /// The member at this place failed, for this reason; the rest keep their lines.
    Failed(usize, String),
    /// Taken, with no word of what went live: each member may be published or not, so
    /// none says why it isn't.
    Unread(String),
}

impl Writer<'_> {
    /// Says each held document's line, once every other publish is done (spec D5). Those
    /// on a loop of links go live together, the documents they link first; each of the
    /// rest gets its single publish again if something it links has gone live since.
    async fn settle(&mut self) -> Result<(), Fatal> {
        let mut members = std::mem::take(&mut self.waiting);
        let at: HashMap<Key, usize> = (members.iter().enumerate())
            .flat_map(|(i, m)| m.names.iter().map(move |k| (k.clone(), i)))
            .collect();
        let links: Vec<Vec<usize>> = (members.iter())
            .map(|m| {
                let mut to: Vec<usize> = (m.links.iter())
                    .filter_map(|(_, c, n)| at.get(&(c.clone(), n.clone())).copied())
                    .collect();
                to.sort_unstable();
                to.dedup();
                to
            })
            .collect();
        for (i, m) in members.iter_mut().enumerate() {
            m.loops = links[i].contains(&i);
        }
        for part in components(&links) {
            let done = if part.len() > MAX_BATCH {
                for &i in &part {
                    let why = format!(
                        "not published; on a loop of links through more than {MAX_BATCH} documents"
                    );
                    self.tell(&mut members[i], Published::Skipped(why), "");
                }
                Ok(())
            } else if part.len() == 1 && !members[part[0]].loops {
                self.again(&mut members[part[0]]).await
            } else {
                self.together(&mut members, part).await
            };
            // Those not said yet are the run's to say as it stops.
            if let Err(f) = done {
                self.waiting = members.into_iter().filter(|m| !m.said).collect();
                return Err(f);
            }
        }
        Ok(())
    }

    /// Says each held document's line as it was: the run stops before they're settled.
    fn flush(&mut self) {
        for mut m in std::mem::take(&mut self.waiting) {
            self.kept(&mut m);
        }
    }

    /// Says what publishing `m` did, and counts it, once.
    fn tell(&mut self, m: &mut Member, done: Published, how: &str) {
        m.said = true;
        self.say(m.drafts, &m.slug, &m.file, &m.name, done, how);
    }

    /// Says `m`'s line from its single publish: not published, for a link to a draft.
    fn kept(&mut self, m: &mut Member) {
        self.tell(m, Published::Skipped(m.why.clone()), "");
    }

    /// Records that `m` went live, as [`Writer::publish`] records a publish.
    fn rose(&mut self, m: &Member) {
        if let Some(own) = &m.own {
            self.live.insert(own.clone(), true);
        }
        if self.dry_run {
            for k in &m.names {
                self.went_live.insert(k.clone(), true);
            }
        }
        self.risen.extend(m.names.iter().cloned());
    }

    /// Whether something `m` links went live after its publish was refused: without
    /// that, sending it again would be refused again.
    fn moved(&self, m: &Member) -> bool {
        let since: HashSet<&Key> = self.risen[m.since..].iter().collect();
        (m.links.iter()).any(|(_, c, n)| since.contains(&(c.clone(), n.clone())))
    }

    /// `m`'s single publish again, if something it links went live since; its line
    /// otherwise.
    async fn again(&mut self, m: &mut Member) -> Result<(), Fatal> {
        if self.scope_lost || !self.moved(m) {
            self.kept(m);
            return Ok(());
        }
        let done = match self.dry_run {
            true => self.held_by_links(m.links.clone()).await?,
            false => publish_one(self.client, &m.c, m.id, &m.body, &m.published_at).await?,
        };
        let done = match done {
            Published::Linked { why, .. } => Published::Skipped(why),
            done => done,
        };
        if done == Published::Done {
            self.rose(m);
        }
        let how = if self.dry_run { " (forecast)" } else { "" };
        self.tell(m, done, how);
        Ok(())
    }

    /// Publishes the `members` at `left`, a loop of links (or a document linking itself),
    /// as one batch. Each round drops the members a refusal names, which keep their
    /// lines, and sends the rest again; one left is sent as a document on its own would be.
    async fn together(
        &mut self,
        members: &mut [Member],
        mut left: Vec<usize>,
    ) -> Result<(), Fatal> {
        let (mut round, mut deadlocks) = (0, 0);
        while !left.is_empty() && !self.scope_lost {
            if round > 0 && left.len() == 1 {
                let m = &mut members[left[0]];
                if !self.moved(m) {
                    break;
                }
                if !m.loops {
                    return self.again(m).await;
                }
            }
            round += 1;
            let sent = match self.dry_run {
                true => self.trial(members, &left).await?,
                false => self.sent(members, &left, &mut deadlocks).await?,
            };
            let refused = match sent {
                Sent::Refused(refused) => refused,
                Sent::Live => {
                    let others = left.len() - 1;
                    let dry = if self.dry_run { ", forecast" } else { "" };
                    let how = match others {
                        0 if self.dry_run => " (forecast)".to_owned(),
                        0 => String::new(),
                        1 => format!(" (with 1 other{dry})"),
                        n => format!(" (with {n} others{dry})"),
                    };
                    for &i in &left {
                        self.rose(&members[i]);
                        self.tell(&mut members[i], Published::Done, &how);
                    }
                    return Ok(());
                }
                Sent::Kept => break,
                Sent::Lost(at) => {
                    self.tell(&mut members[left.remove(at)], Published::ScopeLost, "");
                    break;
                }
                Sent::Failed(at, why) => {
                    self.tell(&mut members[left.remove(at)], Published::Failed(why), "");
                    break;
                }
                Sent::Unread(why) => {
                    for i in std::mem::take(&mut left) {
                        self.tell(&mut members[i], Published::Failed(why.clone()), "");
                    }
                    break;
                }
            };
            for (at, &i) in left.iter().enumerate() {
                if refused.contains(&at) {
                    self.kept(&mut members[i]);
                }
            }
            left.retain(|&i| !members[i].said);
        }
        for i in left {
            self.kept(&mut members[i]);
        }
        Ok(())
    }

    /// A dry run's forecast of a batch of the `members` at `left`: the members whose links
    /// aren't all live once the batch is.
    async fn trial(&mut self, members: &[Member], left: &[usize]) -> Result<Sent, Fatal> {
        let left: Vec<&Member> = left.iter().map(|&i| &members[i]).collect();
        for k in left.iter().flat_map(|m| &m.names) {
            self.went_live.insert(k.clone(), true);
        }
        let mut refused = Vec::new();
        for (at, m) in left.iter().enumerate() {
            if self.held_by_links(m.links.clone()).await? != Published::Done {
                refused.push(at);
            }
        }
        if refused.is_empty() {
            return Ok(Sent::Live);
        }
        // Nothing went live: each is as it was, whether it's sent again or not.
        for m in &left {
            for k in &m.names {
                self.went_live.insert(k.clone(), !m.published_at.is_null());
            }
        }
        Ok(Sent::Refused(refused))
    }

    /// POSTs the `members` at `left` as one batch publish. A deadlock, which names no
    /// entry, is tried again after 1 s, then 2 s: `deadlocks` counts them for the whole
    /// loop, at most 3.
    async fn sent(
        &mut self,
        members: &[Member],
        left: &[usize],
        deadlocks: &mut u64,
    ) -> Result<Sent, Fatal> {
        const PATH: &str = "api/publish-batch";
        let entries: Vec<&Value> = left.iter().map(|&i| &members[i].entry).collect();
        let body = json!({ "documents": entries });
        loop {
            let e = match self.client.send_json(Method::POST, PATH, &body).await {
                Ok(v) if v["docs"].is_array() => return Ok(Sent::Live),
                // Taken, but nothing says what went live.
                Ok(_) => {
                    let why =
                        format!("POST /{PATH} answered without `docs`; it may have gone live");
                    return Ok(Sent::Unread(why));
                }
                Err(e) => e,
            };
            match &e {
                Failure::Status { body, .. } if body["documents"].is_array() => {
                    let named = body["documents"].as_array().into_iter().flatten();
                    let mut named: Vec<usize> = (named.filter_map(Value::as_u64))
                        .filter_map(|i| usize::try_from(i).ok())
                        .filter(|&i| i < left.len())
                        .collect();
                    named.sort_unstable();
                    named.dedup();
                    // Naming none of them, it says nothing to go on.
                    return Ok(match named.is_empty() {
                        true => Sent::Kept,
                        false => Sent::Refused(named),
                    });
                }
                Failure::Status { status: 409, .. } => {
                    *deadlocks += 1;
                    if *deadlocks == 3 {
                        return Ok(Sent::Kept);
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(*deadlocks)).await;
                    continue;
                }
                // Not about one entry: the key's right gone since, as `/api/access` tells.
                Failure::Status { status: 403, .. } => {
                    return Ok(match access(self.client).await? {
                        Ok(access) => {
                            let lost = left
                                .iter()
                                .position(|&i| !may_publish(&access, &members[i].c));
                            lost.map_or(Sent::Kept, Sent::Lost)
                        }
                        Err(why) => Sent::Failed(0, why),
                    });
                }
                // An older server's 404 or 405 among them.
                _ => {}
            }
            return match failed(self.client, "POST", PATH, e) {
                Why::Stop(f) => Err(f),
                Why::File(_) => Ok(Sent::Kept),
            };
        }
    }
}

/// The strongly connected components of the links between `links.len()` documents, where
/// `links[i]` are those `i` links: each component after every one it links. Depth first on
/// stacks of their own, so a long chain can't run out of stack (Kosaraju's).
fn components(links: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let n = links.len();
    // Each document after those it links.
    let (mut seen, mut order) = (vec![false; n], Vec::with_capacity(n));
    for i in 0..n {
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        let mut stack = vec![(i, 0)];
        while let Some((j, k)) = stack.pop() {
            match links[j].get(k) {
                Some(&d) => {
                    stack.push((j, k + 1));
                    if !std::mem::replace(&mut seen[d], true) {
                        stack.push((d, 0));
                    }
                }
                None => order.push(j),
            }
        }
    }
    let mut back = vec![Vec::new(); n];
    for (i, to) in links.iter().enumerate() {
        for &d in to {
            back[d].push(i);
        }
    }
    // The last one finished is on a component nothing left links: what reaches it back
    // and isn't taken is that component. These come out linkers first.
    let (mut taken, mut parts) = (vec![false; n], Vec::new());
    for &i in order.iter().rev() {
        if std::mem::replace(&mut taken[i], true) {
            continue;
        }
        let (mut part, mut stack) = (Vec::new(), vec![i]);
        while let Some(j) = stack.pop() {
            part.push(j);
            for &d in &back[j] {
                if !std::mem::replace(&mut taken[d], true) {
                    stack.push(d);
                }
            }
        }
        part.sort_unstable();
        parts.push(part);
    }
    parts.reverse();
    parts
}

/// The creates among `jobs` that link by id (`by_id`) and are on a cycle of links between
/// creates; links by slug count too, by `key`. Those that can't be on one are trimmed
/// first, so a long chain costs a pass or two.
fn by_id_cycles(
    inputs: &[Input],
    jobs: &[(usize, Job)],
    by_id: &Waits,
    key: impl Fn(&Input) -> Option<Key>,
) -> Vec<usize> {
    let creates: HashMap<Key, usize> = (jobs.iter())
        .filter(|(_, j)| matches!(j, Job::Doc(Matched::Create { .. })))
        .filter_map(|(n, _)| Some((key(&inputs[*n])?, *n)))
        .collect();
    let mut left: HashSet<usize> = (jobs.iter())
        .filter(|(_, j)| matches!(j, Job::Doc(Matched::Create { .. })))
        .map(|(n, _)| *n)
        .collect();
    let to = |n: usize| -> Vec<usize> {
        let by_slug = inputs[n].refs.iter();
        let by_slug = by_slug.filter_map(|r| creates.get(&(r.collection.clone(), r.slug.clone())));
        let by_id = by_id.get(&n).into_iter().flatten().map(|(_, d)| d);
        by_slug.chain(by_id).copied().filter(|d| *d != n).collect()
    };
    // A create linking none of those left can't be on a cycle.
    loop {
        let gone: Vec<usize> = (left.iter())
            .filter(|n| !to(**n).iter().any(|d| left.contains(d)))
            .copied()
            .collect();
        if gone.is_empty() {
            break;
        }
        for n in gone {
            left.remove(&n);
        }
    }
    let on_cycle = |start: usize| {
        let (mut seen, mut stack) = (HashSet::new(), to(start));
        while let Some(n) = stack.pop() {
            if n == start {
                return true;
            }
            if left.contains(&n) && seen.insert(n) {
                stack.extend(to(n));
            }
        }
        false
    };
    // One whose only link on the cycle is by slug: `Plan::of` asks for it already.
    (left.iter())
        .filter(|n| by_id.get(n).is_some_and(|l| !l.is_empty()) && on_cycle(**n))
        .copied()
        .collect()
}

/// `ready` in the order it has, but each document after those it links (by slug or by id)
/// whose `ranks` are no later than its own.
fn linked_first(
    site: &Site,
    inputs: &[Input],
    ready: Vec<(usize, Job)>,
    ranks: &[i8],
) -> Vec<(usize, Job)> {
    // Each job by the collection and slug, and the collection and id, that name it.
    let mut at: HashMap<(&str, String), usize> = HashMap::new();
    for (i, (n, job)) in ready.iter().enumerate() {
        let input = &inputs[*n];
        let id = match job {
            Job::Doc(Matched::Existing { id, .. }) => Some(id.to_string()),
            Job::Links { id, .. } => Some(id.clone()),
            _ => input.id.map(|id| id.to_string()),
        };
        for name in input.slug.iter().cloned().chain(id) {
            at.insert((input.collection.as_str(), name), i);
        }
    }
    let links: Vec<Vec<usize>> = (ready.iter().enumerate())
        .map(|(i, (n, _))| {
            let input = &inputs[*n];
            let by_slug = (input.refs.iter()).map(|r| (r.collection.clone(), r.slug.clone()));
            let by_id = id_links(site, input).map(|(_, c, id)| (c, id.to_string()));
            (by_slug.chain(by_id))
                .filter_map(|(c, name)| at.get(&(c.as_str(), name)).copied())
                .filter(|&d| d != i && ranks[d] <= ranks[i])
                .collect()
        })
        .collect();
    // Depth first on a stack of its own, so a long chain can't run out of stack: each
    // entry is a job and how many of its links are seen to.
    let (mut seen, mut order) = (vec![false; ready.len()], Vec::new());
    for i in 0..ready.len() {
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        let mut stack = vec![(i, 0)];
        while let Some((j, k)) = stack.pop() {
            match links[j].get(k) {
                Some(&d) => {
                    stack.push((j, k + 1));
                    if !std::mem::replace(&mut seen[d], true) {
                        stack.push((d, 0));
                    }
                }
                None => order.push(j),
            }
        }
    }
    let mut ready: Vec<Option<(usize, Job)>> = ready.into_iter().map(Some).collect();
    (order.into_iter())
        .filter_map(|i| ready[i].take())
        .collect()
}

/// What `input` links by id, as a JSON pull writes links, in its fields and its
/// `_published`: each link's top-level field, collection and id.
pub(super) fn id_links<'a>(
    site: &'a Site,
    input: &'a Input,
) -> impl Iterator<Item = (String, String, Uuid)> + 'a {
    let r = match input.collection.as_str() {
        "globals" => site.globals.get(input.slug.as_deref().unwrap_or_default()),
        c => site.collections.get(c),
    };
    let copies = [Some(&input.fields), input.published.as_ref()];
    (r.into_iter())
        .flat_map(move |r| {
            let found = copies.into_iter().flatten();
            found.flat_map(|f| tachyon_core::validate::relations(&r.schema.fields, f))
        })
        .map(|l| {
            let field = l.path.split('.').next().unwrap_or_default().to_owned();
            (field, l.relation_to, l.id)
        })
}

/// How many characters `name` takes as printed, escaped.
fn width(name: &str) -> usize {
    shown(name).chars().count()
}

/// `name` and the spaces that pad it, as printed, to `to` characters.
fn padded(name: &str, to: usize) -> String {
    format!("{name}{}", " ".repeat(to.saturating_sub(width(name))))
}

/// How lines name the document of `input`: by slug, else by `id`.
pub(super) fn name(input: &Input, id: &str) -> String {
    let c = &input.collection;
    // An upload folder's file, by its id here; by its path while it's still to upload.
    if let Some((own, _)) = input.own {
        return match own.is_nil() {
            true => input.file.to_string_lossy().into_owned(),
            false => format!("{c}/{own}"),
        };
    }
    match (&input.slug, input.id) {
        (Some(s), _) => format!("{c}/{s}"),
        (None, Some(i)) => format!("{c}/{i}"),
        (None, None) => format!("{c}/{id}"),
    }
}

/// Each of `keys` (top-level fields of `fields`), and each field set inside them, that the
/// key's access says it can't `action` (`create` or `update`). Sent anyway, the server
/// would refuse or drop it, and every push would see a change.
pub(super) fn refused(
    r: &Remote,
    fields: &Map<String, Value>,
    keys: &[String],
    action: &str,
) -> Vec<String> {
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
pub(super) fn set_inside(v: Option<&Value>, at: &str, out: &mut Vec<String>) {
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

/// The top-level fields publishing `draft` (as read) would change on the live copy, as the
/// server judges them (spec D13): with a file other than the live copy's, every server-set
/// upload field too, since a new file can look like the old one.
pub(super) fn changes(
    fields: &[Field],
    draft: &Map<String, Value>,
    live: Option<&Map<String, Value>>,
) -> Vec<String> {
    let mut out = publish::changes(fields, draft, live, None);
    // The server computes these as it answers; its stored copies don't hold them.
    out.retain(|f| !fields.iter().any(|d| &d.name == f && d.computed));
    // The file's stored hash where both copies know it, else the hash of what was sent.
    let text =
        |m: &Map<String, Value>, k: &str| m.get(k).and_then(Value::as_str).map(str::to_owned);
    let other =
        |l: &Map<String, Value>| match (text(l, "storedSha256"), text(draft, "storedSha256")) {
            (Some(a), Some(b)) => a != b,
            _ => text(l, "sha256") != text(draft, "sha256"),
        };
    if live.is_some_and(other) {
        for f in SERVER_SET {
            if !out.iter().any(|o| o == f) {
                out.push(f.to_string());
            }
        }
    }
    out
}

/// `draft` as replacing its file with the local one (`hash`) leaves it, for a dry run. The
/// server stores what it makes of the bytes (stripped, re-encoded), so the stored hash is
/// known only where a copy already holds those bytes: `live`, else the draft itself; unknown
/// otherwise, and the file is then judged by `sha256`.
fn as_replaced(
    mut draft: Map<String, Value>,
    hash: Option<&str>,
    live: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let sent =
        |m: &Map<String, Value>| hash.is_some() && m.get("sha256").and_then(Value::as_str) == hash;
    let stored = match (live.filter(|l| sent(l)), sent(&draft)) {
        (Some(l), _) => l.get("storedSha256").cloned(),
        (None, true) => draft.get("storedSha256").cloned(),
        (None, false) => None,
    };
    draft.insert("sha256".into(), hash.map_or(Value::Null, |h| h.into()));
    draft.insert("storedSha256".into(), stored.unwrap_or_default());
    draft
}

/// What a dry run forecasts publishing `draft` changes: [`changes`], and where the run
/// replaces the file (`replace`), every server-set upload field, since the replacement is
/// a new file whatever its bytes (the server's file-identity rule).
fn forecast_changes(
    r: &Remote,
    draft: &Map<String, Value>,
    live: Option<&Map<String, Value>>,
    replace: Option<&str>,
) -> Vec<String> {
    let mut out = changes(r.schema.data(), draft, live);
    if replace.is_some() {
        for f in SERVER_SET {
            if !out.iter().any(|o| o == f) {
                out.push(f.to_string());
            }
        }
    }
    out
}

/// What an upload's file sets, in `onlyFields`: the server-set upload fields where `hash`,
/// the local file's, is the draft's file; and, where no sidecar names `alt`, `alt` where
/// the draft's is one a reference in a file of the run gave it, not one that failed (`lost`)
/// (spec D13, P2, R3).
pub(super) fn extras(
    image: &Image,
    hash: Option<&str>,
    draft: &Map<String, Value>,
    lost: &HashSet<String>,
) -> Vec<String> {
    let mut out = Vec::new();
    let ours = |k: &str| hash.is_some() && draft.get(k).and_then(Value::as_str) == hash;
    if ours("sha256") || ours("storedSha256") {
        out.extend(SERVER_SET.iter().map(|f| f.to_string()));
    }
    let alt = draft.get("alt").and_then(Value::as_str);
    let named = image
        .sidecar
        .as_ref()
        .is_some_and(|s| s.contains_key("alt"));
    let given = |a: &str| (image.alts.iter()).any(|(f, given)| given == a && !lost.contains(f));
    if !named && alt.is_some_and(given) {
        out.push("alt".into());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Padded as printed: an escaped character takes the room its escape does.
    #[test]
    fn create_names_pad_by_their_printed_width() {
        assert_eq!(padded("posts/a", 10), "posts/a   ");
        assert_eq!(shown(&padded("a\u{7}b", 10)).chars().count(), 10);
        assert_eq!(padded("a-long-name", 4), "a-long-name");
    }

    /// Loops of links and what links them come out as components, each after every one it
    /// links, however long the loop.
    #[test]
    fn loops_of_links_come_out_after_what_they_link() {
        // 0 <-> 1, 2 -> 0, 3 <-> 4 with 3 -> 2, and 5 linking itself.
        let links = vec![vec![1], vec![0], vec![0], vec![2, 4], vec![3], vec![5]];
        let parts = components(&links);
        assert_eq!(parts.len(), 4, "{parts:?}");
        let at = |i: usize| parts.iter().position(|p| p.contains(&i)).unwrap();
        assert!(
            parts.contains(&vec![0, 1]) && parts.contains(&vec![3, 4]),
            "{parts:?}"
        );
        assert!(at(0) < at(2) && at(2) < at(3), "{parts:?}");
        assert!(parts.contains(&vec![5]), "{parts:?}");
        // A long ring is one component, without running out of stack.
        let n = 100_000;
        let ring: Vec<Vec<usize>> = (0..n).map(|i| vec![(i + 1) % n]).collect();
        assert_eq!(components(&ring).len(), 1);
    }

    /// A chain of updates each linking the next, far longer than a stack of calls would
    /// take: each still goes after the one it links.
    #[test]
    fn a_long_chain_goes_linked_first_without_running_out_of_stack() {
        const N: usize = 50_000;
        let site = Site {
            collections: BTreeMap::new(),
            globals: BTreeMap::new(),
            allow_id_on_create: false,
        };
        let input = |i: usize| Input {
            collection: "parts".into(),
            file: PathBuf::from(format!("parts/p{i}.md")),
            id: None,
            slug: Some(format!("p{i}")),
            slug_from_name: true,
            fields: Map::new(),
            refs: (i + 1 < N)
                .then(|| SlugRef {
                    at: "next".into(),
                    collection: "parts".into(),
                    slug: format!("p{}", i + 1),
                    line: None,
                    rich: false,
                })
                .into_iter()
                .collect(),
            body_field: None,
            status: None,
            published: None,
            locals: Vec::new(),
            markdown: BTreeMap::new(),
            own: None,
        };
        let inputs: Vec<Input> = (0..N).map(input).collect();
        let ready = (0..N)
            .map(|n| (n, Job::Doc(Matched::Failed(String::new()))))
            .collect();
        let order: Vec<usize> = linked_first(&site, &inputs, ready, &[1; N])
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(order, (0..N).rev().collect::<Vec<_>>());
    }
}
