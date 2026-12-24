//! Local files a document names: checked, uploaded once, and put in their places (spec D7).

use super::*;

/// What a link to a local file gets (spec M5).
pub(super) const LOCAL_LINK: &str = "links to local files aren't uploaded yet; upload it and link media:<id>, or use an upload field";

/// The server's own words for a link it refuses.
const SCHEMES: &str = "links must start with http://, https://, mailto:, tel:, / or #";

/// One local file of one input, to look up and upload.
pub(super) struct Want {
    pub input: usize,
    /// Which of the input's `locals`.
    pub local: usize,
    pub target: String,
    /// Its path under the push folder.
    pub rel: PathBuf,
    pub sidecar: Option<Uuid>,
    /// Its sidecar's fields, where it has one.
    pub sidecar_fields: Option<Map<String, Value>>,
    /// Its upload and how it got it, once resolved; a dry run's new upload is nil.
    pub got: Option<(Uuid, Outcome)>,
}

/// Where an error about `l` says it is, before `why`: nothing more than the file's own
/// name for an upload folder's file.
fn about(l: &Local, why: &str) -> String {
    match l.spot {
        Spot::Own => why.to_owned(),
        _ => format!("{}: {}: {why}", l.place, q(&l.path)),
    }
}

/// Checks each input's local files before any request: each is a file under `dir` the walk
/// would read, in one target (`upload_to` picks among several), and the rich text holding
/// it reads with its images in their targets. Then the run stops where the key can't
/// read a target's hashes, and each file is looked up (spec D7, D8, M11). An input with a
/// file failing any of that fails. Returns the inputs left and their files, each put in its
/// place: by its id where one was found, by the nil id where it's still to upload.
#[allow(clippy::too_many_arguments)]
pub(super) async fn prepare(
    client: &Client,
    site: &Site,
    dir: &Path,
    inputs: Vec<Input>,
    upload_to: Option<&str>,
    uploads: &mut Uploads,
    out: &mut Out,
) -> Result<(Vec<Input>, Vec<Want>), Fatal> {
    let mut kept = Vec::with_capacity(inputs.len());
    let mut wants = Vec::new();
    for input in inputs {
        match check(site, dir, &input, upload_to) {
            Ok(picked) => {
                let n = kept.len();
                wants.extend(picked.into_iter().map(|w| Want { input: n, ..w }));
                kept.push(input);
            }
            Err(errors) => out.fail(&input.file.to_string_lossy(), &errors),
        }
    }
    let targets: BTreeSet<&str> = wants.iter().map(|w| w.target.as_str()).collect();
    for t in targets {
        if !uploads::hashes_readable(&site.collections[t]) {
            return Err(uploads::unreadable_hashes(t));
        }
    }
    let mut failed: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let none = Map::new();
    // An upload folder's files first, as `upload` sends them: a dry run's first path to new
    // bytes is the one it says it uploads.
    let mut order: Vec<usize> = (0..wants.len()).collect();
    order.sort_by_key(|&n| !own(&kept, &wants[n]));
    for n in order {
        let w = &mut wants[n];
        let l = &kept[w.input].locals[w.local];
        match (uploads.resolve(client, site, &w.target, &w.rel, w.sidecar, &none, true)).await {
            Ok(got) => w.got = Some(got),
            Err(Why::File(why)) => failed.entry(w.input).or_default().push(about(l, &why)),
            Err(Why::Stop(f)) => return Err(f),
        }
    }
    // Two upload folder files with the same new bytes would make one document twice: both
    // fail, as two files naming one document do (spec D5).
    // Each names the first; the first names the second.
    let mut first: HashMap<(&str, &str), (usize, bool)> = HashMap::new();
    let named = |file: &Path| format!("{} names the same document", q(&file.to_string_lossy()));
    for w in &wants {
        let fresh = w.got.is_some_and(|(id, _)| id.is_nil());
        let Some(hash) = uploads.hash_of(&w.rel).filter(|_| fresh && own(&kept, w)) else {
            continue;
        };
        match first.get_mut(&(w.target.as_str(), hash)) {
            None => {
                first.insert((&w.target, hash), (w.input, false));
            }
            Some((n, said)) => {
                let why = named(&kept[*n].file);
                failed.entry(w.input).or_default().push(why);
                if !std::mem::replace(said, true) {
                    let why = named(&kept[w.input].file);
                    failed.entry(*n).or_default().push(why);
                }
            }
        }
    }
    // Inputs that failed go; the rest are renumbered.
    let mut at = Vec::with_capacity(kept.len());
    let mut left = Vec::with_capacity(kept.len());
    for (n, input) in kept.into_iter().enumerate() {
        match failed.remove(&n) {
            Some(errors) => {
                at.push(None);
                out.fail(&input.file.to_string_lossy(), &errors);
            }
            None => {
                at.push(Some(left.len()));
                left.push(input);
            }
        }
    }
    wants.retain_mut(|w| match at[w.input] {
        Some(n) => {
            w.input = n;
            true
        }
        None => false,
    });
    place(&mut left, &wants);
    Ok((left, wants))
}

/// Uploads what `prepare` found still to upload, or to replace, and puts every file in
/// its place. Returns the inputs whose files failed: each is reported, and isn't written.
pub(super) async fn upload(
    client: &Client,
    site: &Site,
    inputs: &mut [Input],
    wants: &mut [Want],
    waits: &Waits,
    uploads: &mut Uploads,
    out: &mut Out,
) -> Result<HashSet<usize>, Fatal> {
    let mut failed: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut said = HashSet::new();
    // An upload folder's files first: a new one is made with its sidecar's fields.
    let mut order: Vec<usize> = (0..wants.len()).collect();
    order.sort_by_key(|&n| !own(inputs, &wants[n]));
    for n in order {
        let data = data(site, inputs, wants, waits, &wants[n]);
        let w = &mut wants[n];
        let l = &inputs[w.input].locals[w.local];
        match (uploads.resolve(client, site, &w.target, &w.rel, w.sidecar, &data, false)).await {
            Ok(got) => {
                w.got = Some(got);
                say(
                    w,
                    uploads,
                    &mut said,
                    out,
                    own(inputs, w),
                    site.allow_id_on_create,
                );
            }
            Err(Why::File(why)) => failed.entry(w.input).or_default().push(about(l, &why)),
            Err(Why::Stop(f)) => return Err(f),
        }
    }
    place(inputs, wants);
    for (n, errors) in &failed {
        out.fail(&inputs[*n].file.to_string_lossy(), errors);
    }
    Ok(failed.into_keys().collect())
}

/// The inputs whose new upload is made with a field the key can't create: an upload
/// folder file's sidecar fields, or the alt text a post gives an image (`data`), refused
/// as a document's create is (the server would answer 403). Each input naming the same
/// bytes fails with it, rather than upload them another way. Checked before anything is
/// sent, so a dry run fails them too.
pub(super) fn refusals(
    site: &Site,
    inputs: &[Input],
    wants: &[Want],
    waits: &Waits,
    uploads: &Uploads,
) -> BTreeMap<usize, Vec<String>> {
    let mut failed: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut files: HashMap<(&str, &str), (usize, &Path)> = HashMap::new();
    for (n, w) in wants.iter().enumerate() {
        if !w.got.is_some_and(|g| g.1 == Outcome::Uploaded) {
            continue;
        }
        let data = data(site, inputs, wants, waits, w);
        let keys: Vec<String> = data.keys().filter(|k| *k != "id").cloned().collect();
        let refused = refused(&site.collections[&w.target], &data, &keys, "create");
        if !refused.is_empty() {
            let l = &inputs[w.input].locals[w.local];
            let errors = failed.entry(w.input).or_default();
            errors.extend(refused.iter().map(|why| about(l, why)));
            if let Some(hash) = uploads.hash_of(&w.rel) {
                files.insert((&w.target, hash), (n, &w.rel));
            }
        }
    }
    for (n, w) in wants.iter().enumerate() {
        let hash = uploads.hash_of(&w.rel).unwrap_or_default();
        let Some((first, file)) = files.get(&(w.target.as_str(), hash)) else {
            continue;
        };
        if *first != n {
            let why = format!(
                "{} wasn't uploaded: its file failed",
                q(&file.to_string_lossy())
            );
            let l = &inputs[w.input].locals[w.local];
            failed.entry(w.input).or_default().push(about(l, &why));
        }
    }
    failed
}

/// What a dry run would upload: a line per file, as `upload` says it.
pub(super) fn forecast(
    site: &Site,
    inputs: &[Input],
    wants: &[Want],
    uploads: &Uploads,
    out: &mut Out,
) {
    let mut said = HashSet::new();
    let mut order: Vec<&Want> = wants.iter().collect();
    order.sort_by_key(|w| !own(inputs, w));
    for w in order {
        say(
            w,
            uploads,
            &mut said,
            out,
            own(inputs, w),
            site.allow_id_on_create,
        );
    }
}

/// Whether `w` is an upload folder's file, the document itself.
fn own(inputs: &[Input], w: &Want) -> bool {
    inputs[w.input].locals[w.local].spot == Spot::Own
}

/// The `_data` a new upload for `w` is made with: an upload folder's file takes its
/// sidecar's fields but its links, which wait for what they name; then, where the
/// collection has `alt` and that didn't set it, the first alt text a reference to the file
/// gives (spec D7).
fn data(
    site: &Site,
    inputs: &[Input],
    wants: &[Want],
    waits: &Waits,
    w: &Want,
) -> Map<String, Value> {
    let input = &inputs[w.input];
    let mut data = Map::new();
    if own(inputs, w) {
        let links = (input.refs.iter().map(|r| &r.at)).chain(
            input
                .locals
                .iter()
                .filter(|l| l.spot != Spot::Own)
                .map(|l| &l.at),
        );
        let mut links: HashSet<&str> = links.filter_map(|at| at.split('.').next()).collect();
        let by_id = waits.get(&w.input).into_iter().flatten();
        links.extend(by_id.map(|(f, _)| f.as_str()));
        let kept = input
            .fields
            .iter()
            .filter(|(k, _)| !links.contains(k.as_str()));
        data.extend(kept.map(|(k, v)| (k.clone(), v.clone())));
    }
    let has_alt = (site.collections.get(&w.target))
        .is_some_and(|r| r.schema.data().iter().any(|f| f.name == "alt"));
    if has_alt && !data.contains_key("alt") {
        let same = wants
            .iter()
            .filter(|o| o.target == w.target && o.rel == w.rel);
        let alt = same
            .map(|o| &inputs[o.input].locals[o.local].alt)
            .find(|a| !a.is_empty());
        if let Some(alt) = alt {
            data.insert("alt".into(), alt.clone().into());
        }
    }
    // Where the server takes ids on create, the upload keeps its sidecar's (spec D5).
    if let (true, Some(id)) = (site.allow_id_on_create, w.sidecar) {
        data.insert("id".into(), id.to_string().into());
    }
    data
}

/// What the run needs in each target, besides its documents' needs (spec D13). A target
/// with drafts is touched, for `--publish`, by any upload in it the run links (n4); and one
/// the run uploads to must show the key its drafts, or the next run wouldn't find the new
/// draft and would upload it again. An upload folder's new file with links in its sidecar
/// is PATCHed with them after its upload, which needs update.
pub(super) fn plan_uploads(
    site: &Site,
    inputs: &[Input],
    wants: &[Want],
    waits: &Waits,
    plan: &mut Plan,
) {
    for w in wants {
        let input = &inputs[w.input];
        let links = !input.refs.is_empty()
            || input.locals.iter().any(|l| l.spot != Spot::Own)
            || waits.get(&w.input).is_some_and(|v| !v.is_empty());
        if own(inputs, w) && links && w.got.is_some_and(|g| g.1 == Outcome::Uploaded) {
            plan.updates.insert(w.target.clone());
        }
        plan.read_targets.insert(w.target.clone());
        let drafts = (site.collections.get(&w.target)).is_some_and(|r| r.schema.drafts());
        if drafts {
            plan.touched_drafts.insert(w.target.clone());
        }
        match w.got {
            Some((_, Outcome::Uploaded)) => {
                if drafts {
                    plan.finds_drafts.insert(w.target.clone());
                }
                plan.creates.insert(w.target.clone())
            }
            Some((_, Outcome::Replaced)) => plan.updates.insert(w.target.clone()),
            _ => false,
        };
    }
}

/// The line for `w`'s file, once per file: `+ upload`, `~ replace` or `=`. An upload
/// folder's file (`own`) found as it is says nothing here: its document's line says it.
/// A new upload whose sidecar has an id the server won't take (`takes_ids` off) says so,
/// as a new document does (spec D5 step 3).
fn say(
    w: &Want,
    uploads: &Uploads,
    said: &mut HashSet<ImageKey>,
    out: &mut Out,
    own: bool,
    takes_ids: bool,
) {
    let Some((id, how)) = w.got else { return };
    if !said.insert(image_key(&w.target, id, uploads.hash_of(&w.rel))) {
        return;
    }
    if own && how == Outcome::Matched {
        return;
    }
    let (t, rel, size) = (
        &w.target,
        w.rel.display(),
        uploads::size(uploads.size(&w.rel)),
    );
    match how {
        Outcome::Uploaded => {
            out.uploaded += 1;
            let new_id = match (w.sidecar.is_some() && !takes_ids, id.is_nil()) {
                (false, _) => String::new(),
                (true, true) => "; this server doesn't take ids on create".into(),
                (true, false) => format!("; new id {id}; this server doesn't take ids on create"),
            };
            out.line(&format!("+ upload {rel} → {t} ({size}{new_id})"));
        }
        Outcome::Replaced => {
            out.uploaded += 1;
            out.line(&format!("~ replace {rel} → {t}/{id} ({size})"));
        }
        // A dry run's second path to bytes it would upload already said.
        Outcome::Matched if id.is_nil() => {}
        // Named by its file, as `+ upload` is: the id alone doesn't say which.
        Outcome::Matched => out.line(&format!("= {t}/{id} ({rel})")),
    }
}

/// The upload collection a local file at `rel` (under the folder pushed) goes to, of the
/// `targets` its field or body takes: the only one; else the one whose folder holds it, as
/// pull writes uploads (`photos/a.png`); else `upload_to`. Or why there's none, after the
/// file's path.
pub(crate) fn target_for(
    targets: &[String],
    rel: &Path,
    upload_to: Option<&str>,
) -> Result<String, String> {
    if let [one] = targets {
        return Ok(one.clone());
    }
    let folder = rel.components().next().and_then(|c| c.as_os_str().to_str());
    if let Some(t) = targets.iter().find(|t| Some(t.as_str()) == folder) {
        return Ok(t.clone());
    }
    let list = or_list(targets);
    match upload_to {
        Some(to) if targets.iter().any(|t| t == to) => Ok(to.to_owned()),
        Some(to) => Err(format!("can't go to {to}; it takes uploads from {list}")),
        None => Err(format!(
            "could go to {list}; choose one with --upload-to, or put it in that collection's folder"
        )),
    }
}

/// The local files of `input`, each with its target, its path under `dir` and its
/// sidecar's id (as input 0, none resolved); or every reason it can't go.
fn check(
    site: &Site,
    dir: &Path,
    input: &Input,
    upload_to: Option<&str>,
) -> Result<Vec<Want>, Vec<String>> {
    let from = input.file.parent().unwrap_or(Path::new(""));
    let (mut picked, mut errors) = (Vec::new(), Vec::new());
    for (n, l) in input.locals.iter().enumerate() {
        let path = q(&l.path);
        if l.spot == Spot::Link {
            // The link's target, without a fragment or query.
            let p = l.path.split(['#', '?']).next().unwrap_or_default();
            let local = !p.is_empty() && files::open_local(dir, from, p, true).is_ok();
            let why = if local { LOCAL_LINK } else { SCHEMES };
            errors.push(format!("{}: {path}: {why}", l.place));
            continue;
        }
        // The walk found an upload folder's file, by its name as it is: never a path to
        // decode. Nor is front matter's: only a Markdown destination is percent-encoded.
        // A directive's path is written as it is, as front matter's is.
        let markdown = matches!(l.spot, Spot::Image(_) | Spot::Own | Spot::Link);
        let rel = match l.spot {
            Spot::Own => input.file.clone(),
            _ => match files::open_local(dir, from, &l.path, markdown) {
                Ok((rel, ..)) => rel,
                Err(e) => {
                    errors.push(format!("{}: {e}", l.place));
                    continue;
                }
            },
        };
        let target = match target_for(&l.targets, &rel, upload_to) {
            Ok(t) => t,
            Err(why) => {
                errors.push(format!("{}: {path} {why}", l.place));
                continue;
            }
        };
        if !(site.collections.get(&target)).is_some_and(|r| r.schema.upload.is_some()) {
            errors.push(format!(
                "{}: {path}: {target} isn't an upload collection this key can see",
                l.place
            ));
            continue;
        }
        match sidecar(dir, &rel) {
            Ok(side) => picked.push(Want {
                input: 0,
                local: n,
                target,
                rel,
                sidecar: side.as_ref().and_then(|s| s.0),
                sidecar_fields: side.map(|s| s.1),
                got: None,
            }),
            Err(e) => errors.push(about(l, &e)),
        }
    }
    // Each image's span must be the image, and a directive's its path, or the Markdown
    // sent would be cut wrong.
    for l in &input.locals {
        let (Spot::Image(span) | Spot::Directive(span)) = &l.spot else {
            continue;
        };
        let directive = matches!(l.spot, Spot::Directive(_));
        let found = markdown_at(&input.fields, &l.at)
            .and_then(|src| src.get(span.clone()))
            .is_some_and(|text| match directive {
                true => text == l.path,
                false => text.starts_with("!["),
            });
        debug_assert!(found, "{}: {span:?}", l.place);
        if !found {
            errors.push(format!(
                "{}: {}: push couldn't find this image in the Markdown; please report it",
                l.place,
                q(&l.path)
            ));
        }
    }
    if errors.is_empty()
        && input
            .locals
            .iter()
            .any(|l| matches!(l.spot, Spot::Image(_) | Spot::Directive(_)))
    {
        // Read again with each image in the target chosen for it: the reader checked the
        // field's first.
        let mut copy = input.clone();
        let wants: Vec<Want> = (picked.iter())
            .map(|w| Want {
                input: 0,
                local: w.local,
                target: w.target.clone(),
                rel: PathBuf::new(),
                sidecar: None,
                sidecar_fields: None,
                got: Some((Uuid::nil(), Outcome::Matched)),
            })
            .collect();
        place(std::slice::from_mut(&mut copy), &wants);
        let mut seen = HashSet::new();
        for l in &input.locals {
            if let (Spot::Image(_) | Spot::Directive(_), Some((kind, first))) = (&l.spot, &l.rich)
                && seen.insert(l.at.as_str())
                && let Some(src) = (value_at(&mut copy.fields, &l.at))
                    .and_then(|v| v["value"].as_str().map(str::to_owned))
            {
                let none = (&mut Vec::new(), &mut Vec::new());
                markdown(&l.at, kind, &src, *first, none, &mut errors);
            }
        }
    }
    match errors.is_empty() {
        true => Ok(picked),
        false => Err(errors),
    }
}

/// The Markdown of the rich text field at `at` in `fields`, as read.
fn markdown_at<'a>(fields: &'a Map<String, Value>, at: &str) -> Option<&'a str> {
    let (head, rest) = at.split_once('.').unwrap_or((at, ""));
    let v = fields.get(head)?;
    let v = match rest {
        "" => v,
        rest => v.pointer(&format!("/{}", rest.replace('.', "/")))?,
    };
    v["value"].as_str()
}

/// `a`, `a or b`, `a, b or c`.
fn or_list(items: &[String]) -> String {
    match items.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// A sidecar's `id`, and its fields with its `_status` and `_published`.
type Sidecar = (Option<Uuid>, Map<String, Value>);

/// The `id` and fields of `rel`'s sidecar, `<rel>.json`, if it has one (pull
/// `--files` writes it), read as safely as any file of the folder.
fn sidecar(dir: &Path, rel: &Path) -> Result<Option<Sidecar>, String> {
    let mut name = rel.as_os_str().to_owned();
    name.push(".json");
    let side = PathBuf::from(name);
    if std::fs::symlink_metadata(dir.join(&side)).is_err() {
        return Ok(None);
    }
    let src = files::read_text(dir, &side)?;
    let shown = side.display();
    let v: Value = serde_json::from_str(&src).map_err(|e| format!("{shown} isn't JSON: {e}"))?;
    let Value::Object(mut v) = v else {
        return Err(format!("{shown} isn't a JSON object"));
    };
    let id = v.remove("id");
    // The CLI's own `_` keys name no field; `_status` and `_published` say what to publish.
    v.retain(|k, _| !k.starts_with('_') || ["_status", "_published"].contains(&k.as_str()));
    let id = match id.as_ref() {
        None | Some(Value::Null) => None,
        Some(id) => Some(
            (id.as_str().and_then(as_id)).ok_or_else(|| format!("{shown}: `id` isn't a UUID"))?,
        ),
    };
    Ok(Some((id, v)))
}

/// A local file's upload, as `--publish` publishes it before what links it (spec D13, R3).
pub(super) struct Image {
    /// Nil for a dry run's new upload.
    pub id: Uuid,
    /// A path to it under the push folder: the first the run names.
    pub rel: PathBuf,
    /// Uploaded by this run.
    pub created: bool,
    /// Its file replaced by this run (or a dry run's plan).
    pub replaced: bool,
    /// Its sidecar's fields, with its `_status` and `_published`, where it has one.
    pub sidecar: Option<Map<String, Value>>,
    /// The files of the run linking it, by path.
    pub by: BTreeSet<String>,
    /// The alt text each reference to it gives, where it gives one, with that file.
    pub alts: Vec<(String, String)>,
    /// An upload folder's file in this run: published as that document is.
    pub own: bool,
}

/// An upload by its collection and its id; a dry run's new one, not made yet, by its
/// bytes' hash, so two paths to it are one.
pub(super) type ImageKey = (String, String);

/// The key of the upload `id` in `target`, whose file hashes to `hash`.
pub(super) fn image_key(target: &str, id: Uuid, hash: Option<&str>) -> ImageKey {
    match id.is_nil() {
        true => (target.to_owned(), format!("#{}", hash.unwrap_or_default())),
        false => (target.to_owned(), id.to_string()),
    }
}

/// Every upload of `wants`, and by each input's file, the uploads it links (not its own).
pub(super) fn images(
    inputs: &[Input],
    wants: &[Want],
    uploads: &Uploads,
) -> (BTreeMap<ImageKey, Image>, HashMap<PathBuf, Vec<ImageKey>>) {
    let (mut all, mut linked) = (BTreeMap::new(), HashMap::new());
    for w in wants {
        let Some((id, how)) = w.got else { continue };
        let key = image_key(&w.target, id, uploads.hash_of(&w.rel));
        let l = &inputs[w.input].locals[w.local];
        let image = all.entry(key.clone()).or_insert_with(|| Image {
            id,
            rel: w.rel.clone(),
            created: false,
            replaced: false,
            sidecar: None,
            by: BTreeSet::new(),
            alts: Vec::new(),
            own: false,
        });
        image.created |= how == Outcome::Uploaded;
        image.replaced |= how == Outcome::Replaced;
        if image.sidecar.is_none() {
            image.sidecar = w.sidecar_fields.clone();
        }
        match l.spot {
            Spot::Own => image.own = true,
            _ => {
                let file = inputs[w.input].file.to_string_lossy().into_owned();
                if !l.alt.is_empty() {
                    image.alts.push((file.clone(), l.alt.clone()));
                }
                image.by.insert(file);
                let mine: &mut Vec<ImageKey> =
                    linked.entry(inputs[w.input].file.clone()).or_default();
                if !mine.contains(&key) {
                    mine.push(key);
                }
            }
        }
    }
    (all, linked)
}

/// Puts each resolved file of `wants` in its input's fields: an upload field takes its id
/// (`{relationTo, value}` where it takes several collections), and an image in rich text
/// becomes `![](media:<collection>/<id>)` in the Markdown sent, the rest of which is kept
/// as written. Rewritten from the Markdown as read, so it can be put again.
fn place(inputs: &mut [Input], wants: &[Want]) {
    // By input and field: each image's span, and what takes its place.
    type Edits = Vec<(std::ops::Range<usize>, String)>;
    let mut images: BTreeMap<(usize, String), Edits> = BTreeMap::new();
    for w in wants {
        let Some((id, _)) = w.got else { continue };
        let input = &mut inputs[w.input];
        let l = &input.locals[w.local];
        match &l.spot {
            Spot::Field(many) => {
                let v = match many {
                    true => json!({"relationTo": w.target, "value": id.to_string()}),
                    false => id.to_string().into(),
                };
                if let Some(at) = value_at(&mut input.fields, &l.at) {
                    *at = v;
                }
            }
            Spot::Image(span) => images
                .entry((w.input, l.at.clone()))
                .or_default()
                .push((span.clone(), format!("![](media:{}/{id})", w.target))),
            // Only the path goes, after the directive's own `media:`; its fields stay.
            Spot::Directive(span) => images
                .entry((w.input, l.at.clone()))
                .or_default()
                .push((span.clone(), format!("{}/{id}", w.target))),
            Spot::Own => input.own = w.got,
            Spot::Link => {}
        }
    }
    for ((n, at), mut edits) in images {
        let input = &mut inputs[n];
        let Some(v) = value_at(&mut input.fields, &at) else {
            continue;
        };
        let src = (input.markdown.entry(at))
            .or_insert_with(|| v["value"].as_str().unwrap_or_default().to_owned());
        let mut out = src.clone();
        edits.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
        // shortcut: a multi-line image becomes one line, so the server's line numbers after
        // it shift; keep its line breaks if errors there confuse
        for (span, to) in edits {
            if out.get(span.clone()).is_some() {
                out.replace_range(span, &to);
            }
        }
        *v = as_markdown(&out);
    }
}
