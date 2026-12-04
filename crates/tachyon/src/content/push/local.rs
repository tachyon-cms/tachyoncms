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
    /// Its sidecar's keys, where it has one.
    pub sidecar_keys: Option<Vec<String>>,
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
    for w in &mut wants {
        let l = &kept[w.input].locals[w.local];
        match (uploads.resolve(client, site, &w.target, &w.rel, w.sidecar, &none, true)).await {
            Ok(got) => w.got = Some(got),
            Err(Why::File(why)) => failed.entry(w.input).or_default().push(about(l, &why)),
            Err(Why::Stop(f)) => return Err(f),
        }
    }
    // Two upload folder files with the same new bytes would make one document twice: both
    // fail, as two files naming one document do (spec D5).
    let mut new: HashMap<(&str, &str), &Path> = HashMap::new();
    for w in &wants {
        let fresh = w.got.is_some_and(|(id, _)| id.is_nil());
        let Some(hash) = uploads.hash_of(&w.rel).filter(|_| fresh && own(&kept, w)) else {
            continue;
        };
        let file = &kept[w.input].file;
        if let Some(other) = new.insert((&w.target, hash), file) {
            for (n, named) in [(w.input, other), (at_input(&kept, other), file.as_path())] {
                let why = format!("{} names the same document", q(&named.to_string_lossy()));
                failed.entry(n).or_default().push(why);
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
    uploads: &mut Uploads,
    out: &mut Out,
) -> Result<HashSet<usize>, Fatal> {
    let mut failed: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut said = HashSet::new();
    // An upload folder's files first: a new one is made with its sidecar's fields.
    let mut order: Vec<usize> = (0..wants.len()).collect();
    order.sort_by_key(|&n| !own(inputs, &wants[n]));
    for n in order {
        let data = data(site, inputs, wants, &wants[n]);
        let w = &mut wants[n];
        let l = &inputs[w.input].locals[w.local];
        match (uploads.resolve(client, site, &w.target, &w.rel, w.sidecar, &data, false)).await {
            Ok(got) => {
                w.got = Some(got);
                say(w, uploads, &mut said, out, own(inputs, w));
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

/// What a dry run would upload: a line per file, as `upload` says it.
pub(super) fn forecast(inputs: &[Input], wants: &[Want], uploads: &Uploads, out: &mut Out) {
    let mut said = HashSet::new();
    let mut order: Vec<&Want> = wants.iter().collect();
    order.sort_by_key(|w| !own(inputs, w));
    for w in order {
        say(w, uploads, &mut said, out, own(inputs, w));
    }
}

/// The input of `file`.
fn at_input(inputs: &[Input], file: &Path) -> usize {
    inputs
        .iter()
        .position(|i| i.file == file)
        .unwrap_or_default()
}

/// Whether `w` is an upload folder's file, the document itself.
fn own(inputs: &[Input], w: &Want) -> bool {
    inputs[w.input].locals[w.local].spot == Spot::Own
}

/// The `_data` a new upload for `w` is made with: an upload folder's file takes its
/// sidecar's fields but its links, which wait for what they name; then, where the
/// collection has `alt` and that didn't set it, the first alt text a reference to the file
/// gives (spec D7).
fn data(site: &Site, inputs: &[Input], wants: &[Want], w: &Want) -> Map<String, Value> {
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
        let links: HashSet<&str> = links.filter_map(|at| at.split('.').next()).collect();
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
    data
}

/// What the run needs in each target, besides its documents' needs (spec D13). A target
/// with drafts is touched, for `--publish`, by any upload in it the run links (n4); and one
/// the run uploads to must show the key its drafts, or the next run wouldn't find the new
/// draft and would upload it again.
pub(super) fn plan_uploads(site: &Site, wants: &[Want], plan: &mut Plan) {
    for w in wants {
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
fn say(
    w: &Want,
    uploads: &Uploads,
    said: &mut HashSet<(String, PathBuf)>,
    out: &mut Out,
    own: bool,
) {
    let Some((id, how)) = w.got else { return };
    if !said.insert((w.target.clone(), w.rel.clone())) {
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
            out.line(&format!("+ upload {rel} → {t} ({size})"));
        }
        Outcome::Replaced => {
            out.uploaded += 1;
            out.line(&format!("~ replace {rel} → {t}/{id} ({size})"));
        }
        // A dry run's second path to bytes it would upload already said.
        Outcome::Matched if id.is_nil() => {}
        Outcome::Matched => out.line(&format!("= {t}/{id}")),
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
            let local = !p.is_empty() && files::open_local(dir, from, p).is_ok();
            let why = if local { LOCAL_LINK } else { SCHEMES };
            errors.push(format!("{}: {path}: {why}", l.place));
            continue;
        }
        let target = match (l.targets.as_slice(), upload_to) {
            ([one], _) => one.clone(),
            (several, Some(to)) if several.iter().any(|t| t == to) => to.to_owned(),
            (several, to) => {
                let list = or_list(several);
                errors.push(match to {
                    Some(to) => format!(
                        "{}: {path} can't go to {to}; it takes uploads from {list}",
                        l.place
                    ),
                    None => format!(
                        "{}: {path} could go to {list}; choose one with --upload-to",
                        l.place
                    ),
                });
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
        // The walk found an upload folder's file, by its name as it is: never a path to
        // decode.
        let rel = match l.spot {
            Spot::Own => input.file.clone(),
            _ => match files::open_local(dir, from, &l.path) {
                Ok((rel, ..)) => rel,
                Err(e) => {
                    errors.push(format!("{}: {e}", l.place));
                    continue;
                }
            },
        };
        match sidecar(dir, &rel) {
            Ok(side) => picked.push(Want {
                input: 0,
                local: n,
                target,
                rel,
                sidecar: side.as_ref().and_then(|s| s.0),
                sidecar_keys: side.map(|s| s.1),
                got: None,
            }),
            Err(e) => errors.push(about(l, &e)),
        }
    }
    // Each image's span must be the image, or the Markdown sent would be cut wrong.
    for l in &input.locals {
        let Spot::Image(span) = &l.spot else { continue };
        let found = markdown_at(&input.fields, &l.at)
            .and_then(|src| src.get(span.clone()))
            .is_some_and(|image| image.starts_with("!["));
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
            .any(|l| matches!(l.spot, Spot::Image(_)))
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
                sidecar_keys: None,
                got: Some((Uuid::nil(), Outcome::Matched)),
            })
            .collect();
        place(std::slice::from_mut(&mut copy), &wants);
        let mut seen = HashSet::new();
        for l in &input.locals {
            if let (Spot::Image(_), Some((kind, first))) = (&l.spot, &l.rich)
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

/// A sidecar's `id`, and its field names.
type Sidecar = (Option<Uuid>, Vec<String>);

/// The `id` and field names of `rel`'s sidecar, `<rel>.json`, if it has one (pull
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
    let Value::Object(v) = v else {
        return Err(format!("{shown} isn't a JSON object"));
    };
    // `id` and the CLI's own `_` keys name no field.
    let keys = (v.keys())
        .filter(|k| *k != "id" && !k.starts_with('_'))
        .cloned()
        .collect();
    let id = match v.get("id") {
        None | Some(Value::Null) => None,
        Some(id) => Some(
            (id.as_str().and_then(as_id)).ok_or_else(|| format!("{shown}: `id` isn't a UUID"))?,
        ),
    };
    Ok(Some((id, keys)))
}

/// A local file's upload, as `--publish` publishes it before what links it (spec D13, R3).
pub(super) struct Image {
    /// Nil for a dry run's new upload.
    pub id: Uuid,
    /// Uploaded by this run.
    pub created: bool,
    /// Its sidecar's keys, where it has one.
    pub sidecar: Option<Vec<String>>,
    /// The alt text each reference to it gives.
    pub alts: BTreeSet<String>,
    /// An upload folder's file in this run: published as that document is.
    pub own: bool,
}

/// An upload by its collection and its path under the push folder.
pub(super) type ImageKey = (String, PathBuf);

/// Every upload of `wants`, and by each input's file, the uploads it links (not its own).
pub(super) fn images(
    inputs: &[Input],
    wants: &[Want],
) -> (BTreeMap<ImageKey, Image>, HashMap<PathBuf, Vec<ImageKey>>) {
    let (mut all, mut linked) = (BTreeMap::new(), HashMap::new());
    for w in wants {
        let Some((id, how)) = w.got else { continue };
        let key = (w.target.clone(), w.rel.clone());
        let l = &inputs[w.input].locals[w.local];
        let image = all.entry(key.clone()).or_insert_with(|| Image {
            id,
            created: false,
            sidecar: w.sidecar_keys.clone(),
            alts: BTreeSet::new(),
            own: false,
        });
        image.created |= how == Outcome::Uploaded;
        match l.spot {
            Spot::Own => image.own = true,
            _ => {
                image.alts.insert(l.alt.clone());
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
