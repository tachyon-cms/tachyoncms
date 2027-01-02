//! Pull: a server's documents written to a folder as the JSON files push reads back (spec
//! D10, D14). The server's answers are untrusted: every name written is derived by
//! `paths`, and nothing is written outside the folder or through a link.

use std::collections::{HashMap, HashSet};
use std::fs::{self, Metadata, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Map, Value};
use tachyon_core::CollectionSchema;
use tachyon_core::schema::{Field, FieldKind, data_fields};
use tachyon_core::uploads::SERVER_SET;
use uuid::Uuid;

use super::files::{self, Entry};
use super::out::shown;
use super::paths::{Claims, collection_dir, doc_name, upload_by_id, upload_name};
use super::push::{Why, encode, failed, read_document};
use super::{Remote, Site, as_id, draft_param, load_site};
use crate::client::{self, Client, ClientArgs, Exit, Failure, Fatal, Lost};

mod markdown;

/// `tachyon content pull`.
#[derive(clap::Args)]
pub struct PullArgs {
    /// The folder to write: one subfolder per collection.
    pub dir: PathBuf,
    #[command(flatten)]
    pub client: ClientArgs,
    /// Write a document as Markdown where push would read every field of it back.
    #[arg(long)]
    pub markdown: bool,
    /// Download upload collections' files, each beside a JSON sidecar of its fields.
    #[arg(long)]
    pub files: bool,
    /// Pull only this collection or global. Repeat for more.
    #[arg(long = "collection")]
    pub collections: Vec<String>,
    /// Pull the globals too.
    #[arg(long)]
    pub globals: bool,
    /// The most documents one collection may have, 100 000 unless raised. Pull holds a
    /// collection whole while it writes, and the memory it may take grows with this.
    #[arg(long, value_name = "N", default_value_t = MAX_DOCS as u64,
          value_parser = clap::value_parser!(u64).range(1..=100_000_000))]
    pub max_documents: u64,
    /// Pull only the documents this finds, as a list's `where` reads it:
    /// field[operator]=value, like status[equals]=published or title[like]=launch. Repeat
    /// to narrow it further. Needs one --collection.
    #[arg(long = "where", value_name = "FILTER")]
    pub filters: Vec<String>,
    /// Write only these fields, with commas between, like title,summary; seo.title for one
    /// inside a group. Not a field inside an array or blocks, which push writes back whole.
    /// The slug field comes too, since it names the file. Needs one --collection.
    #[arg(long, value_name = "FIELDS")]
    pub fields: Option<String>,
    /// The order to list in, as a list's `sort` reads it: a field, with `-` before it for
    /// the other way round, like -publishedAt. Needs one --collection.
    #[arg(long, value_name = "FIELD", allow_hyphen_values = true)]
    pub sort: Option<String>,
    /// Pull at most this many documents, the first in --sort's order. Needs one
    /// --collection.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    pub limit: Option<u64>,
}

/// What `--where`, `--fields`, `--sort` and `--limit` ask of a collection's list.
#[derive(Default)]
pub struct Selection {
    /// `&where…&sort…&select…`, as the working copies' list adds it.
    query: String,
    /// `&select…` alone, as the published copies' list adds it.
    select: String,
    /// The most documents to pull.
    take: Option<usize>,
    /// Some documents are left out, so files of others aren't leftovers.
    filtered: bool,
}

/// The array or blocks field dotted `path` reaches inside, if it does, as `path` names it
/// up to there. Only a group's fields are kept apart when pushed back.
fn through_rows(fields: &[Field], path: &str) -> Option<String> {
    let parts: Vec<&str> = path.split('.').collect();
    let mut fields = data_fields(fields).into_owned();
    for (n, part) in parts.iter().enumerate().take(parts.len() - 1) {
        let f = fields.iter().find(|f| f.name == *part)?;
        match &f.kind {
            FieldKind::Group { fields: inner } => fields = data_fields(inner).into_owned(),
            FieldKind::Array { .. } | FieldKind::Blocks { .. } => {
                return Some(parts[..=n].join("."));
            }
            // Anything else has no fields: the server says so.
            _ => return None,
        }
    }
    None
}

/// How `--where` is written, said when it isn't.
const WHERE_FORM: &str = "write it as field[operator]=value, like status[equals]=published";

impl Selection {
    /// `args`' selection, checked for its form: the server judges the fields it names.
    fn of(args: &PullArgs) -> Result<Self, Fatal> {
        let mut sel = Selection {
            take: args.limit.map(|n| n as usize),
            filtered: !args.filters.is_empty() || args.limit.is_some(),
            ..Selection::default()
        };
        for given in &args.filters {
            let bad = || Fatal(format!("--where {given}: {WHERE_FORM}"));
            let (key, value) = given.split_once('=').ok_or_else(bad)?;
            // `where[title][equals]`, as a list's URL has it, reads the same.
            let key = match key.strip_prefix("where") {
                Some(rest) if rest.starts_with('[') => rest.to_owned(),
                _ => match key.find('[') {
                    Some(at) if at > 0 => format!("[{}]{}", &key[..at], &key[at..]),
                    _ => return Err(bad()),
                },
            };
            if !key.ends_with(']') {
                return Err(bad());
            }
            let param = format!("&{}={}", encode(&format!("where{key}")), encode(value));
            tachyon_core::query::parse_query(&param[1..]).map_err(|_| bad())?;
            sel.query.push_str(&param);
        }
        if let Some(sort) = &args.sort {
            if sort.is_empty() || sort == "-" {
                return Err(Fatal(
                    "--sort: name a field, like title or -publishedAt".into(),
                ));
            }
            // The server refuses `after` with it, and pull pages by `after`.
            if sort.strip_prefix('-').unwrap_or(sort) == "_publishAt" {
                return Err(Fatal(format!(
                    "--sort {sort}: the server pages that order by number only, and pull \
                     pages by cursor; sort by another field"
                )));
            }
            sel.query.push_str(&format!("&sort={}", encode(sort)));
        }
        if let Some(fields) = &args.fields {
            for path in fields.split(',') {
                let parts: Vec<&str> = path.split('.').collect();
                if parts.iter().any(|p| p.is_empty()) {
                    return Err(Fatal(format!(
                        "--fields {fields}: name fields with commas between, like \
                         title,summary or seo.title"
                    )));
                }
                let key: String = parts.iter().map(|p| format!("[{p}]")).collect();
                sel.select
                    .push_str(&format!("&{}=true", encode(&format!("select{key}"))));
            }
        }
        Ok(sel)
    }

    /// The first flag given, to name in a refusal.
    fn flag(args: &PullArgs) -> Option<&'static str> {
        [
            (!args.filters.is_empty(), "--where"),
            (args.fields.is_some(), "--fields"),
            (args.sort.is_some(), "--sort"),
            (args.limit.is_some(), "--limit"),
        ]
        .into_iter()
        .find_map(|(given, flag)| given.then_some(flag))
    }
}

/// How much one collection's listing may hold: `docs` documents and `budget` bytes once
/// parsed, the budget growing with the documents allowed past the default.
#[derive(Clone, Copy)]
pub struct Limits {
    docs: usize,
    budget: usize,
}

impl Limits {
    fn of(docs: usize) -> Self {
        let budget = BUDGET.saturating_mul(docs.div_ceil(MAX_DOCS).max(1));
        Self { docs, budget }
    }
}

/// The prefix of pull's temp files: a dot-file, so push's walk skips a leftover.
const TEMP: &str = ".tachyon-pull-";
/// The most documents one collection may list (spec M12).
const MAX_DOCS: usize = 100_000;
/// A listing's page size, halved while a page runs past the client's cap.
const PAGE: usize = 100;
/// The most memory one collection's documents may take once parsed, as [`weight`] counts
/// it, both passes and any copy together: past it the collection fails, so a server can't
/// make pull hold much more than this.
const BUDGET: usize = 512 << 20;
/// The most a downloaded file may be (spec D14).
const MAX_FILE: u64 = 1 << 30;
/// What a parsed JSON value costs beyond its text: a `serde_json::Value` is 32 bytes, so
/// `0,` on the wire (2 bytes) takes 16 times that once parsed.
const NODE: usize = 32;

/// Pulls into `args.dir`. Exit 0 when every document was written, 1 when some failed, 2
/// when the run stopped.
pub async fn pull(args: PullArgs) -> Exit {
    match run(&args).await {
        Ok(exit) => exit,
        Err(Fatal(why)) => {
            eprintln!("{}", shown(&why));
            Exit::Stopped
        }
    }
}

/// Counts and claims of one run.
struct Run<'a> {
    dir: &'a Path,
    claims: Claims,
    written: usize,
    failed: usize,
    /// Documents listed by their published copy, their draft hidden from the key: not
    /// written, since that copy isn't the working copy push would change (#523).
    skipped: usize,
    /// Collections that couldn't be listed: not documents, so counted apart.
    collections_failed: usize,
    /// Where each document was written: an upload's file, not its sidecar.
    ids: HashMap<Uuid, PathBuf>,
    /// Twins left as they are, with the other document's id they carry: their `?` lines
    /// wait for the end of the run, when every document has been written.
    noted: HashMap<PathBuf, Option<Uuid>>,
    /// Documents whose write failed.
    lost: HashSet<Uuid>,
    /// A twin couldn't be removed: exit 1, but no document failed.
    untidy: bool,
    /// The documents skipped, whose files are left as they are.
    hidden: HashSet<Uuid>,
    /// The id each file read to protect skipped documents' files holds, and whether push's
    /// reader judged it, so the leftover pass doesn't read it again. An upload's is under
    /// its file, read from its sidecar.
    stored: HashMap<PathBuf, (Option<Uuid>, bool)>,
    /// The names taken for skipped documents: kept, not written, so still listed.
    kept: HashSet<PathBuf>,
}

impl<'a> Run<'a> {
    fn new(dir: &'a Path) -> Self {
        Run {
            dir,
            claims: Claims::default(),
            written: 0,
            failed: 0,
            skipped: 0,
            collections_failed: 0,
            ids: HashMap::new(),
            noted: HashMap::new(),
            lost: HashSet::new(),
            untidy: false,
            hidden: HashSet::new(),
            stored: HashMap::new(),
            kept: HashSet::new(),
        }
    }

    /// The other-format file beside `rel`, just written for document `id` (spec I4, N4):
    /// removed only when it's a regular file push's reader reads back with that id, and
    /// never in an upload folder when it has a sidecar (it's an upload). Anything else
    /// stays, noted for a `?` line.
    fn twin(&mut self, site: &Site, rel: &Path, id: Uuid, upload: bool) {
        let other = match rel.extension().and_then(|e| e.to_str()) {
            Some("json") => "md",
            _ => "json",
        };
        let twin = rel.with_extension(other);
        let path = self.dir.join(&twin);
        let Ok(before) = fs::symlink_metadata(&path) else {
            return;
        };
        let mut sidecar = path.clone().into_os_string();
        sidecar.push(".json");
        if upload && fs::symlink_metadata(sidecar).is_ok_and(|m| m.is_file()) {
            return;
        }
        // `x.json` beside the upload `x` is its sidecar, never a document (spec M4).
        if upload && other == "json" && fs::symlink_metadata(path.with_extension("")).is_ok() {
            return;
        }
        let collection = rel.iter().next().and_then(|c| c.to_str()).unwrap_or("");
        let read = before
            .is_file()
            .then(|| files::read_text(self.dir, &twin).ok())
            .flatten()
            .and_then(|src| read_document(site, collection, &twin, &src).ok())
            .and_then(|input| input.id);
        let same = read == Some(id);
        // Still the file just read: nothing swapped in since.
        // shortcut: (dev, ino) recheck narrows but can't close the swap window without
        // unlinkat; upgrade if libc is ever allowed
        let unchanged = || {
            fs::symlink_metadata(&path)
                .is_ok_and(|m| m.is_file() && (m.dev(), m.ino()) == (before.dev(), before.ino()))
        };
        if same && unchanged() {
            match fs::remove_file(&path) {
                Ok(()) => println!("- {}", shown(&twin.to_string_lossy())),
                Err(e) => {
                    let why = format!("{}: couldn't remove it: {e}", twin.display());
                    eprintln!("✗ {}", shown(&why));
                    self.untidy = true;
                }
            }
            return;
        }
        self.noted.insert(twin, read.filter(|r| *r != id));
    }

    /// The `?` line of each twin left as it is: where its document went, when this run
    /// wrote that elsewhere.
    fn twins_left(&self) {
        let mut noted: Vec<_> = self.noted.iter().collect();
        noted.sort();
        for (twin, read) in noted {
            let why = match read.and_then(|r| self.ids.get(&r)) {
                Some(at) => format!("now written as {}; delete the old file", at.display()),
                None if read.is_some_and(|r| self.hidden.contains(&r)) => {
                    "its draft is hidden from this key; left as it is".into()
                }
                None => {
                    let stem = twin.file_stem().unwrap_or_default().to_string_lossy();
                    format!("also named {stem}; not written by pull, left as it is")
                }
            };
            eprintln!("? {}", shown(&format!("{}: {why}", twin.display())));
        }
    }

    /// `rel`, a document file under a pulled folder: listed unless this run wrote it or
    /// already listed it (spec I4, q7).
    fn leftover(&self, site: &Site, collection: &str, rel: &Path) {
        let wrote = fs::symlink_metadata(self.dir.join(rel)).is_ok_and(|m| self.claims.has(&m));
        if wrote || self.noted.contains_key(rel) {
            return;
        }
        let (id, judged) = match self.stored.get(rel) {
            Some(known) => *known,
            None => self.stored_id(site, collection, rel),
        };
        self.left(rel, id, judged);
    }

    /// The id document file `rel` holds, and whether push's reader judged it. Not judged
    /// (unreadable, over the size push reads, or `users`, which push refuses), the id is
    /// read as it's written: a JSON file's own `id`, or a Markdown file's front matter
    /// `id:` line.
    fn stored_id(&self, site: &Site, collection: &str, rel: &Path) -> (Option<Uuid>, bool) {
        let read = files::read_text(self.dir, rel)
            .ok()
            .map(|src| read_document(site, collection, rel, &src));
        match read {
            Some(Ok(input)) => (input.id, true),
            _ => (raw_id(self.dir, rel), false),
        }
    }

    /// The id the file at `rel` holds, from the walk's reading or read now: an upload's
    /// from its sidecar.
    fn id_at(&self, site: &Site, collection: &str, rel: &Path, upload: bool) -> Option<Uuid> {
        if let Some((id, _)) = self.stored.get(rel) {
            return *id;
        }
        match upload {
            true => raw_id(self.dir, &sidecar_of(rel)),
            false => self.stored_id(site, collection, rel).0,
        }
    }

    /// Whether a skipped document may take `rel`: nothing there, or a file holding no
    /// id, or a skipped document's. A file holding another document's id is that one's.
    fn spare(&self, site: &Site, collection: &str, rel: &Path, upload: bool) -> bool {
        (self.id_at(site, collection, rel, upload)).is_none_or(|id| self.hidden.contains(&id))
    }

    /// Takes every file under `folder` that holds a skipped document's id, whatever its
    /// name, so no document is written over a skipped one's file under an older name. A
    /// document file's other-format twin goes with it, as the name the skipped document
    /// has now takes both, unless another document's file is there. Each id read is kept
    /// for the leftover pass.
    fn take_hidden(&mut self, site: &Site, folder: &str, upload: bool) -> Result<(), Fatal> {
        let walked = files::walk(self.dir, &[folder.to_owned()], &|_| upload)?.entries;
        let mut taken = Vec::new();
        for e in walked {
            match e {
                Entry::Document { collection, path } => {
                    let known = self.stored_id(site, &collection, &path);
                    if known.0.is_some_and(|id| self.hidden.contains(&id)) {
                        taken.push((collection, path.clone()));
                    }
                    self.stored.insert(path, known);
                }
                Entry::Upload { file, sidecar, .. } => {
                    let id = sidecar.as_deref().and_then(|s| raw_id(self.dir, s));
                    if let Some(sidecar) = sidecar
                        && id.is_some_and(|id| self.hidden.contains(&id))
                    {
                        self.keep(&file);
                        self.keep(&sidecar);
                    }
                    self.stored.insert(file, (id, id.is_some()));
                }
                Entry::Skipped { .. } => {}
            }
        }
        // Twins after every file is read, so a twin's own id is known.
        for (collection, path) in taken {
            self.keep(&path);
            let twin = path.with_extension(if is_json(&path) { "md" } else { "json" });
            if self.spare(site, &collection, &twin, false) {
                self.keep(&twin);
            }
        }
        Ok(())
    }

    /// Takes `rel` for a skipped document, if no other took it.
    fn keep(&mut self, rel: &Path) {
        if self.claims.take(self.dir, rel) {
            self.kept.insert(rel.to_owned());
        }
    }

    /// `file`, an upload's file under a pulled upload folder, with its sidecar if any:
    /// listed with its sidecar's `id` unless this run wrote it, or tried to and said why.
    /// Never removed.
    fn leftover_upload(&self, file: &Path, sidecar: Option<&Path>) {
        let wrote = fs::symlink_metadata(self.dir.join(file)).is_ok_and(|m| self.claims.has(&m));
        let id = match self.stored.get(file) {
            Some((id, _)) => *id,
            None => sidecar.and_then(|s| raw_id(self.dir, s)),
        };
        // Taken for a skipped upload, or its document written elsewhere, it's still
        // listed: nothing was said about it.
        let said = !self.kept.contains(file)
            && !id.is_some_and(|id| self.hidden.contains(&id) || self.ids.contains_key(&id));
        if wrote || (self.claims.taken(file) && said) {
            return;
        }
        self.left(file, id, id.is_some());
    }

    /// `file`, not a document, under a pulled document folder: an image a post pointed at
    /// once. Pull writes Markdown that points at upload folders or ids, never at these, so
    /// one it didn't write is listed. Never removed.
    fn leftover_other(&self, file: &Path) {
        let wrote = fs::symlink_metadata(self.dir.join(file)).is_ok_and(|m| self.claims.has(&m));
        if !wrote {
            let why = "nothing this pull wrote points at it; left as it is";
            eprintln!("? {}", shown(&format!("{}: {why}", file.display())));
        }
    }

    /// The `?` line of `rel`, a file this run didn't write, by the `id` it carries: `judged`
    /// when that's the document it is.
    fn left(&self, rel: &Path, id: Option<Uuid>, judged: bool) {
        let why = match id.and_then(|id| self.ids.get(&id)) {
            Some(at) => format!("now written as {}; delete the old file", at.display()),
            None if id.is_some_and(|id| self.lost.contains(&id)) => {
                "its document failed to write this run; left as it is".into()
            }
            None if id.is_some_and(|id| self.hidden.contains(&id)) => {
                "its draft is hidden from this key; left as it is".into()
            }
            // A file with no `id` names no document: a hand-written one, not a lost one.
            None if judged && id.is_some() => {
                "not on the server (or not readable with this key)".into()
            }
            None => "not written by this pull; left as it is".into(),
        };
        eprintln!("? {}", shown(&format!("{}: {why}", rel.display())));
    }

    /// The last line: documents pulled, written, failed and skipped, then collections that
    /// failed.
    fn summary(&self) -> String {
        let skipped = match self.skipped {
            0 => String::new(),
            n => format!(", {n} skipped"),
        };
        let collections = match self.collections_failed {
            0 => String::new(),
            1 => ", 1 collection failed".into(),
            n => format!(", {n} collections failed"),
        };
        format!(
            "pulled {}: {} written, {} failed{skipped}{collections}",
            self.written + self.failed + self.skipped,
            self.written,
            self.failed
        )
    }

    fn exit(&self) -> Exit {
        if self.failed > 0 || self.collections_failed > 0 || self.untidy {
            Exit::Failed
        } else {
            Exit::Ok
        }
    }

    fn fail(&mut self, why: &str) {
        eprintln!("✗ {}", shown(why));
        self.failed += 1;
    }

    /// A collection that couldn't be pulled at all.
    fn fail_collection(&mut self, why: &str) {
        eprintln!("✗ {}", shown(why));
        self.collections_failed += 1;
    }

    /// Writes document `id`'s `bytes` at `rel`, claimed first and recorded after (spec
    /// I3), then settles its twin.
    fn save(&mut self, site: &Site, rel: &Path, id: Uuid, upload: bool, bytes: &[u8]) {
        let written = write_file(self.dir, rel, bytes);
        self.record(site, rel, id, upload, written);
    }

    /// Records the write of document `id` at `rel`, which `written` says how it went.
    fn record(
        &mut self,
        site: &Site,
        rel: &Path,
        id: Uuid,
        upload: bool,
        written: Result<Metadata, String>,
    ) {
        match written {
            Ok(meta) => {
                self.claims.wrote(&meta);
                self.written += 1;
                let at = if upload {
                    rel.with_extension("")
                } else {
                    rel.into()
                };
                self.ids.insert(id, at);
                println!("+ {}", shown(&rel.to_string_lossy()));
                if meta.len() > files::TEXT_CAP {
                    let why = format!(
                        "{}: over {} MiB, so content push won't read it back",
                        rel.display(),
                        files::TEXT_CAP >> 20
                    );
                    eprintln!("! {}", shown(&why));
                }
                self.twin(site, rel, id, upload);
            }
            Err(why) => {
                self.lost.insert(id);
                self.fail(&format!("{}: {why}", rel.display()));
            }
        }
    }
}

async fn run(args: &PullArgs) -> Result<Exit, Fatal> {
    // Its form is checked before anything is sent.
    let mut sel = Selection::of(args)?;
    let key = tachyon_core::env::env_value("TACHYON_API_KEY").map_err(Fatal)?;
    let (server, key) = client::key_and_server(&args.client, key)?;
    let client = client::connect(server, &key)?;
    let access = client.first_contact().await?;
    let site = load_site(&client, access).await?;

    let (mut collections, mut globals) = (Vec::new(), Vec::new());
    for given in &args.collections {
        let c = given.strip_suffix('/').unwrap_or(given);
        // Named twice, pulled once: a second pass would write each document again.
        if collections.contains(&c) || globals.contains(&c) {
            continue;
        }
        if site.collections.contains_key(c) {
            collections.push(c);
        } else if site.globals.contains_key(c) {
            globals.push(c);
        } else {
            return Err(Fatal(format!(
                "--collection {given}: there's no collection or global {c} this key can read"
            )));
        }
    }
    // A filter names one schema's fields, and `--limit` the first documents of one list.
    if let Some(flag) = Selection::flag(args) {
        match (collections.as_slice(), globals.as_slice()) {
            _ if args.globals => {
                return Err(Fatal(format!(
                    "{flag} filters one collection and can't apply to globals; pull them \
                     without it"
                )));
            }
            ([c], []) => {
                let r = &site.collections[*c];
                if args.fields.is_some() && r.schema.upload.is_some() {
                    return Err(Fatal(format!(
                        "--fields: {c} is an upload collection, whose files need every field"
                    )));
                }
                // Push writes an array or blocks field back whole: a field of its rows
                // pulled alone would clear the others.
                if let Some(fields) = &args.fields {
                    for path in fields.split(',') {
                        if let Some(rows) = through_rows(&r.schema.fields, path) {
                            return Err(Fatal(format!(
                                "--fields {path}: {rows} is a list of rows, which push writes \
                                 back whole; pull all of {rows}, or leave it out"
                            )));
                        }
                    }
                }
                // The slug names the file: without it, the file is named by its id.
                if let Some(f) = r.schema.slug_field().filter(|_| args.fields.is_some()) {
                    let key = encode(&format!("select[{}]", f.name));
                    if !sel.select.contains(&format!("&{key}=")) {
                        sel.select.push_str(&format!("&{key}=true"));
                    }
                }
            }
            ([], [g]) => {
                return Err(Fatal(format!(
                    "{flag} filters one collection: {g} is a global"
                )));
            }
            _ => {
                return Err(Fatal(format!(
                    "{flag} filters one collection: name it with --collection"
                )));
            }
        }
    }
    sel.query.push_str(&sel.select.clone());
    if args.collections.is_empty() {
        // Auth collections only when named (spec D3).
        collections = (site.collections.keys())
            .map(String::as_str)
            .filter(|c| *c != "users")
            .collect();
    }
    if args.globals {
        globals = site.globals.keys().map(String::as_str).collect();
    }
    // Uploads first: a `.md` links a file pulled this run by its path.
    collections.sort_by_key(|c| site.collections[*c].schema.upload.is_none());
    fs::create_dir_all(&args.dir)
        .map_err(|e| Fatal(format!("couldn't make {}: {e}", args.dir.display())))?;

    let mut run = Run::new(&args.dir);
    // What the documents pulled as Markdown link to, asked for once a run.
    let mut known = markdown::Known::default();
    // The folders listed whole, for leftovers.
    let mut pulled = Vec::new();
    for slug in collections {
        let r = &site.collections[slug];
        let Some(folder) = collection_dir(slug) else {
            eprintln!("! {}: that name can't be a folder; not pulled", shown(slug));
            continue;
        };
        // Its documents are files: a sidecar alone would push back as a document with
        // no file.
        if r.schema.upload.is_some() && !args.files {
            eprintln!(
                "! {}: an upload collection; pull it with --files",
                shown(slug)
            );
            continue;
        }
        if let Some(why) = built_in(&r.schema) {
            run.fail_collection(&format!("{slug}: {why}"));
            continue;
        }
        let limits = Limits::of(args.max_documents as usize);
        let docs = match list_by(&client, r, slug, limits, &sel).await {
            Ok(docs) => docs,
            Err(Why::Stop(f)) => return Err(f),
            Err(Why::File(why)) => {
                run.fail_collection(&why);
                continue;
            }
        };
        sweep(&args.dir.join(folder));
        let slug_field = r.schema.slug_field().map(|f| f.name.as_str());
        // Where documents may share a filename, a download names its document (spec N1):
        // the schema scopes filenames, or two listed documents share one, skipped or not.
        let compound =
            (r.schema.upload.as_ref()).is_some_and(|u| u.filename_compound_index.is_some());
        let mut seen = HashSet::new();
        let shared: HashSet<String> = (docs.iter())
            .filter_map(|(d, _)| d.get("filename")?.as_str())
            .filter(|n| !seen.insert(*n))
            .map(str::to_owned)
            .collect();
        // A draft list reads a document whose draft the key can't read as its published
        // copy, and marks it: not the working copy, so not written. The names its file
        // would have are taken first, so no other document is written over that file.
        let (docs, hidden): (Vec<_>, Vec<_>) = (docs.into_iter())
            .partition(|(d, _)| d.get("_draftHidden") != Some(&Value::Bool(true)));
        let mut skipped = 0;
        let mut wanted = Vec::new();
        for (d, _) in &hidden {
            let Some(id) = d.get("id").and_then(Value::as_str).and_then(as_id) else {
                run.fail(&format!("{slug}: the server sent a document without an id"));
                continue;
            };
            if !run.hidden.insert(id) {
                run.fail(&format!("{slug}: the server sent {id} twice"));
                continue;
            }
            skipped += 1;
            let folder = Path::new(folder);
            let names = match d.get("filename").and_then(Value::as_str) {
                Some(f) if r.schema.upload.is_some() => {
                    let name = upload_name(f, id);
                    vec![folder.join(&name), folder.join(format!("{name}.json"))]
                }
                _ => {
                    let name = slug_field.and_then(|f| d.get(f)).and_then(Value::as_str);
                    let at = |ext| folder.join(doc_name(name, id, ext));
                    vec![at("json"), at("md")]
                }
            };
            wanted.push(names);
        }
        let upload = r.schema.upload.is_some();
        // Their files under any name first, then the names they have now where no other
        // document's file is.
        if skipped > 0
            && let Err(Fatal(why)) = run.take_hidden(&site, folder, upload)
        {
            run.fail_collection(&format!(
                "{slug}: couldn't look for the files of the documents it skips, so none \
                 was written: {why}"
            ));
            continue;
        }
        for names in wanted {
            // An upload's file and sidecar go together, by the sidecar's id.
            let spare = match upload {
                true => run.spare(&site, folder, &names[0], true),
                false => true,
            };
            for rel in names {
                if spare && (upload || run.spare(&site, folder, &rel, false)) {
                    run.keep(&rel);
                }
            }
        }
        run.skipped += skipped;
        let why = match skipped {
            0 => None,
            1 => Some("1 skipped; its draft is hidden from this key".to_owned()),
            n => Some(format!(
                "{n} skipped; their drafts are hidden from this key"
            )),
        };
        if let Some(why) = why {
            eprintln!("! {}", shown(&format!("{slug}: {why}")));
        }
        // `users` is JSON only (spec D10): push refuses it whatever its form.
        let markdown = args.markdown && slug != "users" && markdown::takes_markdown(&r.schema);
        if markdown {
            let wanted = markdown::wanted(&r.schema, docs.iter().map(|(d, _)| d));
            known.lookup(&client, &site, wanted).await?;
        }
        for (draft, published) in docs {
            let Some(id) = draft.get("id").and_then(Value::as_str).and_then(as_id) else {
                run.fail(&format!("{slug}: the server sent a document without an id"));
                continue;
            };
            if run.ids.contains_key(&id) || run.lost.contains(&id) || run.hidden.contains(&id) {
                run.fail(&format!("{slug}: the server sent {id} twice"));
                continue;
            }
            if r.schema.upload.is_some() {
                let file = File {
                    folder,
                    draft: &draft,
                    published: published.as_ref(),
                    id,
                    by_id: compound
                        || (draft.get("filename").and_then(Value::as_str))
                            .is_some_and(|n| shared.contains(n)),
                };
                pull_file(&mut run, &client, &site, r, slug, file).await?;
                if let Some(file) = run.ids.get(&id) {
                    known.pulled(&args.dir, slug, id, file);
                }
                continue;
            }
            let name = slug_field
                .and_then(|f| draft.get(f))
                .and_then(Value::as_str);
            // The whole-file check reads it as named by its slug; by id, it reads the same,
            // since the file holds its slug field.
            let as_md = |rel: &Path| {
                let p = published.as_ref();
                markdown::to_markdown_file(&site, slug, rel, &r.schema, &draft, p, id, &known)
            };
            let md = match markdown {
                true => as_md(&Path::new(folder).join(doc_name(name, id, "md"))),
                false => None,
            };
            let ext = if matches!(md, Some(Ok(_))) {
                "md"
            } else {
                "json"
            };
            let file = doc_name(name, id, ext);
            let mut rel = Path::new(folder).join(&file);
            // A slug that can't be a file name is saved by id, and listed (spec D14).
            // The slug is the server's words: quoted with the key hidden, and cut.
            if let Some(name) = name.filter(|n| file != format!("{n}.{ext}")) {
                let why = match name {
                    "" => "its slug is empty".to_owned(),
                    name => format!("its slug {} can't be a file name", client.their_words(name)),
                };
                let why = format!("{}: {why}; saved by id", rel.display());
                eprintln!("! {}", shown(&why));
            }
            if !run.claims.take(run.dir, &rel) {
                // Only a slug names a file other than by id, and the id wasn't written
                // yet: taken by id, it came twice.
                let by_id = Path::new(folder).join(format!("{id}.{ext}"));
                let took = match name {
                    Some(name) if rel != by_id && run.claims.take(run.dir, &by_id) => name,
                    // Its id came once (checked above): a skipped document's file, or a
                    // name folding to one already written, holds this name too.
                    _ => {
                        let why = match name.filter(|_| rel != by_id) {
                            Some(name) => format!(
                                "another document already took {}, and this name too; not \
                                 written",
                                client.their_words(name)
                            ),
                            None => "another document's file already has this name; not \
                                     written"
                                .into(),
                        };
                        run.lost.insert(id);
                        run.fail(&format!("{}: {why}", by_id.display()));
                        continue;
                    }
                };
                rel = by_id;
                eprintln!(
                    "! {}",
                    shown(&format!(
                        "{}: another document already took {took}",
                        rel.display()
                    ))
                );
            }
            let bytes = match md {
                Some(Ok(text)) => text,
                lost => {
                    if let Some(Err(why)) = lost {
                        lost_markdown(&client, &rel, &why);
                    }
                    to_json(&r.schema, &draft, published.as_ref(), id)
                }
            };
            run.save(&site, &rel, id, false, bytes.as_bytes());
        }
        // Files of the documents a filter leaves out aren't leftovers.
        if !sel.filtered {
            pulled.push(folder.to_owned());
        }
    }

    if !globals.is_empty() {
        sweep(&args.dir.join("globals"));
    }
    for slug in globals {
        let r = &site.globals[slug];
        if let Some(why) = built_in(&r.schema) {
            run.fail(&format!("globals/{slug}: {why}"));
            continue;
        }
        let (draft, published) = match global(&client, r, slug).await {
            Ok(Some(pair)) => pair,
            Ok(None) => {
                eprintln!("! globals/{}: never saved; nothing to pull", shown(slug));
                continue;
            }
            Err(Why::Stop(f)) => return Err(f),
            Err(Why::File(why)) => {
                run.fail(&why);
                continue;
            }
        };
        let Some(id) = draft.get("id").and_then(Value::as_str).and_then(as_id) else {
            eprintln!("! globals/{}: never saved; nothing to pull", shown(slug));
            continue;
        };
        // A global's file is named by its slug, which is an identifier like a
        // collection's: by id, push couldn't find it.
        let Some(name) = collection_dir(slug) else {
            eprintln!(
                "! globals/{}: that name can't be a file; not pulled",
                shown(slug)
            );
            continue;
        };
        let md = match args.markdown && markdown::takes_markdown(&r.schema) {
            true => {
                let wanted = markdown::wanted(&r.schema, std::iter::once(&draft));
                known.lookup(&client, &site, wanted).await?;
                let rel = Path::new("globals").join(format!("{name}.md"));
                let p = published.as_ref();
                markdown::to_markdown_file(&site, "globals", &rel, &r.schema, &draft, p, id, &known)
            }
            false => None,
        };
        let ext = if matches!(md, Some(Ok(_))) {
            "md"
        } else {
            "json"
        };
        let rel = Path::new("globals").join(format!("{name}.{ext}"));
        if !run.claims.take(run.dir, &rel) {
            run.fail(&format!("{}: already written by this run", rel.display()));
            continue;
        }
        let bytes = match md {
            Some(Ok(text)) => text,
            lost => {
                if let Some(Err(why)) = lost {
                    lost_markdown(&client, &rel, &why);
                }
                to_json(&r.schema, &draft, published.as_ref(), id)
            }
        };
        run.save(&site, &rel, id, false, bytes.as_bytes());
    }

    run.twins_left();
    // Only what was pulled whole: with one global named, another's file isn't a leftover.
    if args.globals {
        pulled.push("globals".to_owned());
    }
    // An empty list walks every folder.
    if !pulled.is_empty() {
        let is_upload =
            |c: &str| (site.collections.get(c)).is_some_and(|r| r.schema.upload.is_some());
        match files::walk(&args.dir, &pulled, &is_upload) {
            Ok(walked) => {
                for e in walked.entries {
                    match e {
                        Entry::Document { collection, path } => {
                            run.leftover(&site, &collection, &path)
                        }
                        Entry::Upload { file, sidecar, .. } => {
                            run.leftover_upload(&file, sidecar.as_deref())
                        }
                        Entry::Skipped { .. } => {}
                    }
                }
                for file in walked.others {
                    run.leftover_other(&file);
                }
            }
            Err(Fatal(why)) => eprintln!(
                "! {}",
                shown(&format!("couldn't look for files pull didn't write: {why}"))
            ),
        }
    }

    println!("{}", run.summary());
    Ok(run.exit())
}

/// The line of a document written as JSON at `rel` since Markdown would lose `why` (spec
/// M13): the server's words, as `why` may quote them.
fn lost_markdown(client: &Client, rel: &Path, why: &str) {
    let why = format!(
        "{}: written as JSON; Markdown would lose {}",
        rel.display(),
        client.their_words(why)
    );
    eprintln!("! {}", shown(&why));
}

/// One upload document to pull with its file.
struct File<'a> {
    folder: &'a str,
    draft: &'a Map<String, Value>,
    published: Option<&'a Map<String, Value>>,
    id: Uuid,
    /// The download names the document: its filename may not pick it alone (spec N1).
    by_id: bool,
}

/// Downloads upload document `f`'s file into its folder, then writes its sidecar (spec D10,
/// M4). A download that fails leaves nothing behind, and fails the document.
async fn pull_file(
    run: &mut Run<'_>,
    client: &Client,
    site: &Site,
    r: &Remote,
    slug: &str,
    f: File<'_>,
) -> Result<(), Fatal> {
    let (folder, id) = (Path::new(f.folder), f.id);
    let Some(filename) = f.draft.get("filename").and_then(Value::as_str) else {
        run.fail(&format!("{slug}: the server sent {id} without a filename"));
        return Ok(());
    };
    let mut name = upload_name(filename, id);
    if name != filename {
        let why = format!(
            "{}: its filename {} can't be a file name; saved by id",
            folder.join(&name).display(),
            client.their_words(filename)
        );
        eprintln!("! {}", shown(&why));
    }
    let sidecar = |name: &str| folder.join(format!("{name}.json"));
    // The file and its sidecar, both: an upload named `a.png.json` would be another's
    // sidecar (spec D10).
    let mut take = |name: &str| {
        let pair = [&folder.join(name), &sidecar(name)];
        run.claims.take_all(run.dir, &pair.map(PathBuf::as_path))
    };
    if !take(&name) {
        let by = upload_by_id(filename, id);
        // Its id came once (checked by the caller): a skipped upload's file, or a name
        // folding to one already written, holds this name too.
        if by == name || !take(&by) {
            let why = match by == name {
                true => "another document's file already has this name; not written".into(),
                false => format!(
                    "another document already took {}, and this name too; not written",
                    client.their_words(filename)
                ),
            };
            run.lost.insert(id);
            run.fail(&format!("{}: {why}", folder.join(&by).display()));
            return Ok(());
        }
        name = by;
        let why = format!(
            "{}: another document already took {}",
            folder.join(&name).display(),
            client.their_words(filename)
        );
        eprintln!("! {}", shown(&why));
    }
    let rel = folder.join(&name);
    // The draft's file is the one pulled (spec P5).
    let differs = |p: &Map<String, Value>| {
        ["filename", "storedSha256"]
            .iter()
            .any(|k| p.get(*k) != f.draft.get(*k))
    };
    if f.published.is_some_and(differs) {
        let why = format!(
            "{}: its published file differs from the draft's and isn't pulled; _published \
             can't restore it on another server",
            rel.display()
        );
        eprintln!("! {}", shown(&why));
    }
    let filesize = f.draft.get("filesize").and_then(Value::as_u64);
    if filesize.is_some_and(|n| n > MAX_FILE) {
        run.lost.insert(id);
        run.fail(&format!(
            "{}: its file is over 1 GiB, more than pull downloads",
            rel.display()
        ));
        return Ok(());
    }
    let Ok(seg) = client::segment(filename) else {
        run.lost.insert(id);
        run.fail(&format!(
            "{}: its filename can't be part of a path",
            rel.display()
        ));
        return Ok(());
    };
    let mut query = Vec::new();
    if r.drafts {
        query.push("draft=true".to_owned());
    }
    if f.by_id {
        query.push(format!("id={id}"));
    }
    let mut path = format!("api/{slug}/file/{}", escaped(seg));
    if !query.is_empty() {
        path = format!("{path}?{}", query.join("&"));
    }
    let hash = f.draft.get("storedSha256").and_then(Value::as_str);
    let side = sidecar(&name);
    let json = to_json(&r.schema, f.draft, f.published, id);
    let paths = (rel.as_path(), side.as_path());
    match fetch(
        run.dir,
        paths,
        json.as_bytes(),
        client,
        &path,
        filesize,
        hash,
    )
    .await
    {
        Ok((file, sidecar)) => {
            run.claims.wrote(&file);
            println!("+ {}", shown(&rel.to_string_lossy()));
            run.record(site, &side, id, true, sidecar);
        }
        Err(Why::Stop(f)) => return Err(f),
        Err(Why::File(why)) => {
            run.lost.insert(id);
            run.fail(&why);
        }
    }
    Ok(())
}

/// Downloads `path` to `rel` under `dir` through a temp file, as [`write_file`] writes, and
/// writes `json` as its sidecar `side`. The file is renamed into place only when every byte
/// came, exactly `filesize` of them (at most 1 GiB without one), they hash to `hash` where
/// the document gives one (spec s5), and the sidecar is ready beside it: a new file never
/// sits beside an old sidecar describing other bytes. Returns the file's metadata and how
/// the sidecar went.
async fn fetch(
    dir: &Path,
    (rel, side): (&Path, &Path),
    json: &[u8],
    client: &Client,
    path: &str,
    filesize: Option<u64>,
    hash: Option<&str>,
) -> Result<(Metadata, Result<Metadata, String>), Why> {
    let at = |p: &Path, why: String| Why::File(format!("{}: {why}", p.display()));
    let (temp, file) = Temp::open(dir, rel).map_err(|w| at(rel, w))?;
    // Both targets checked before a byte is asked for.
    let (sidecar, mut f) = Temp::open(dir, side).map_err(|w| at(side, w))?;
    let mut file = tokio::fs::File::from_std(file);
    let got = match client
        .download(path, filesize.unwrap_or(MAX_FILE), &mut file)
        .await
    {
        Ok(got) => got,
        Err(Lost::Stop(f)) => return Err(Why::Stop(f)),
        Err(Lost::File(why)) => return Err(at(rel, why)),
        Err(Lost::TooBig) => {
            let why = match filesize {
                Some(n) => format!("more than the {n} bytes its document gives as its filesize"),
                None => "more than 1 GiB".to_owned(),
            };
            return Err(at(rel, format!("the server sent {why}")));
        }
    };
    let len = (file.metadata().await)
        .map_err(|e| at(rel, format!("couldn't read it back: {e}")))?
        .len();
    drop(file);
    if hash.is_some_and(|h| !h.eq_ignore_ascii_case(&got)) {
        let why = "the server sent a different file than the document describes";
        return Err(at(rel, why.into()));
    }
    // `filesize` is the stored object's length on every upload: with no hash, a body cut
    // short and cleanly is caught here.
    if let Some(n) = filesize.filter(|n| *n != len) {
        let why =
            format!("the server sent {len} bytes, not the {n} its document gives as its filesize");
        return Err(at(rel, why));
    }
    f.write_all(json)
        .map_err(|e| at(side, format!("couldn't write it: {e}")))?;
    let meta = temp.keep().map_err(|w| at(rel, w))?;
    // shortcut: a crash or a failed rename between these two renames leaves the new file
    // beside the old sidecar; two files can't move in one rename. Upgrade if it's seen.
    Ok((meta, sidecar.keep()))
}

/// `s` as one path segment: every byte but unreserved ones percent-encoded.
fn escaped(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            b => format!("%{b:02X}"),
        })
        .collect()
}

/// Why `schema` can't be written: a field named like a key pull writes itself, which the
/// file would carry twice. A TachyonCMS server refuses those names; another may not.
fn built_in(schema: &CollectionSchema) -> Option<String> {
    let mut names = schema.data().iter().map(|f| f.name.as_str());
    let taken = names.find(|n| ["id", "_status", "_published"].contains(n))?;
    Some(format!(
        "it has a field named {taken}, which pull writes itself; not pulled"
    ))
}

fn is_json(rel: &Path) -> bool {
    rel.extension().is_some_and(|e| e == "json")
}

/// The `id` the document file or sidecar `rel` under `dir` holds as written, read whole
/// whatever its size: a JSON file's own `id`, or the `id:` line of a Markdown file's front
/// matter, whether or not the rest of it reads. No link is followed.
fn raw_id(dir: &Path, rel: &Path) -> Option<Uuid> {
    #[derive(serde::Deserialize)]
    struct Id {
        id: Option<String>,
    }
    let (file, _) = files::open_inside(dir, rel).ok()?;
    let file = BufReader::new(file);
    if is_json(rel) {
        let found: Id = serde_json::from_reader(file).ok()?;
        return found.id.as_deref().and_then(as_id);
    }
    // Front matter is short: past 64 KiB, push refuses it whatever it holds.
    let mut lines = file.take(64 * 1024).lines().map_while(Result::ok);
    if lines.next()?.trim_start_matches('\u{feff}').trim_end() != "---" {
        return None;
    }
    lines
        .take_while(|l| l.trim_end() != "---")
        .find_map(|l| l.strip_prefix("id:").map(|v| v.trim().to_owned()))
        .and_then(|v| as_id(v.trim_matches(|c| c == '"' || c == '\'')))
}

/// The sidecar of upload file `file`.
fn sidecar_of(file: &Path) -> PathBuf {
    let mut sidecar = file.as_os_str().to_owned();
    sidecar.push(".json");
    sidecar.into()
}

/// A document's copies: its working copy, and its published copy where there is one.
pub type Copies = (Map<String, Value>, Option<Map<String, Value>>);

/// Every document of collection `slug`, listed whole before anything is written (spec q7):
/// the working copy (drafts where the key reads them), joined by id with the published
/// copy. Where the collection has drafts the key can't read, the copy listed is the
/// published one.
#[cfg(test)]
pub async fn list(
    client: &Client,
    r: &Remote,
    slug: &str,
    limits: Limits,
) -> Result<Vec<Copies>, Why> {
    list_by(client, r, slug, limits, &Selection::default()).await
}

/// How many ids one published-copy lookup asks for: 50 fit in a URL with room to spare.
const ID_BATCH: usize = 50;

/// [`list`], narrowed by `sel`. The filter, order and limit judge the working copy; each
/// document's published copy is read by id, so a filter matching a draft keeps the copy
/// that says it's published.
async fn list_by(
    client: &Client,
    r: &Remote,
    slug: &str,
    limits: Limits,
    sel: &Selection,
) -> Result<Vec<Copies>, Why> {
    let Limits { docs, budget } = limits;
    let mut held = 0;
    let first = format!("{}{}", draft_param(r), sel.query);
    let docs = pages(client, slug, &first, (&mut held, budget), docs, sel.take).await?;
    // Joined by the id parsed, so two spellings of one id meet.
    let id = |d: &Map<String, Value>| d.get("id").and_then(Value::as_str).and_then(as_id);
    let mut published: Option<HashMap<Uuid, Map<String, Value>>> = None;
    if r.drafts {
        let published_list = format!("&draft=false{}", sel.select);
        let listed = match sel.filtered {
            false => {
                let held = (&mut held, budget);
                pages(client, slug, &published_list, held, limits.docs, None).await?
            }
            true => {
                let ids: Vec<String> = docs.iter().filter_map(id).map(|u| u.to_string()).collect();
                let mut listed = Vec::new();
                for batch in ids.chunks(ID_BATCH) {
                    let by_id = format!("{published_list}&where[id][in]={}", batch.join(","));
                    let held = (&mut held, budget);
                    listed.extend(pages(client, slug, &by_id, held, limits.docs, None).await?);
                }
                listed
            }
        };
        let by_id = listed.into_iter().filter_map(|d| Some((id(&d)?, d)));
        published = Some(by_id.collect());
    }
    let mut out = Vec::with_capacity(docs.len());
    for d in docs {
        let p = match &mut published {
            Some(p) => id(&d).and_then(|id| p.remove(&id)),
            // The published copy is the one listed: a clone, held as well.
            None if r.schema.drafts() => {
                hold(&mut held, NODE + entries(&d), budget, slug)?;
                Some(d.clone())
            }
            None => None,
        };
        out.push((d, p));
    }
    Ok(out)
}

/// About the memory `v` takes once parsed: [`NODE`] a value, plus string and key bytes.
/// serde_json's nesting limit (128) bounds the recursion.
fn weight(v: &Value) -> usize {
    NODE + match v {
        Value::String(s) => s.len(),
        Value::Array(a) => a.iter().map(weight).sum(),
        Value::Object(o) => entries(o),
        _ => 0,
    }
}

/// [`weight`] of an object's entries.
fn entries(o: &Map<String, Value>) -> usize {
    o.iter().map(|(k, v)| k.len() + weight(v)).sum()
}

/// Adds `n` to `held`: past `budget`, collection `slug` fails.
fn hold(held: &mut usize, n: usize, budget: usize, slug: &str) -> Result<(), Why> {
    *held += n;
    if *held > budget {
        return Err(format!(
            "{slug}: its documents need more than {} MiB of memory, more than pull holds for \
             one collection",
            budget >> 20
        )
        .into());
    }
    Ok(())
}

/// Every page of `api/<slug>` with `draft` added to its query (spec D10, M12), each
/// answer's [`weight`] added to `held`, which may not pass `budget`; at most `max`
/// documents. With `take`, the first `take` of them, and no more asked for.
async fn pages(
    client: &Client,
    slug: &str,
    draft: &str,
    (held, budget): (&mut usize, usize),
    max: usize,
    take: Option<usize>,
) -> Result<Vec<Map<String, Value>>, Why> {
    let seg = client::segment(slug).map_err(|Fatal(why)| Why::File(why))?;
    let (mut out, mut limit, mut after) = (Vec::new(), PAGE, None::<String>);
    let mut seen = HashSet::new();
    loop {
        let want = take.map_or(limit, |t| limit.min(t - out.len()));
        let mut path = format!("api/{seg}?limit={want}&depth=0{draft}");
        if let Some(a) = &after {
            path.push_str(&format!("&after={}", encode(a)));
        }
        let mut v = match client.get_json(&path).await {
            Ok(v) => {
                hold(held, weight(&v), budget, slug)?;
                v
            }
            Err(Failure::TooBig) if limit > 1 => {
                limit /= 2;
                continue;
            }
            Err(e) => return Err(failed(client, "GET", &path, e)),
        };
        // `get`, never an index: an answer that isn't an object must not panic.
        let Some(Value::Array(docs)) = v.get_mut("docs").map(Value::take) else {
            return Err(format!("GET /api/{slug} answered without docs").into());
        };
        let more = v.get("hasNextPage") == Some(&Value::Bool(true));
        // Empty pages, each with a new cursor, would page forever under the cap.
        if docs.is_empty() && more {
            return Err(format!("GET /api/{slug} answered an empty page with a next page").into());
        }
        for d in docs {
            match d {
                Value::Object(m) => out.push(m),
                _ => {
                    return Err(
                        format!("GET /api/{slug} answered a document that isn't one").into(),
                    );
                }
            }
        }
        if let Some(t) = take.filter(|t| out.len() >= *t) {
            out.truncate(t);
            return Ok(out);
        }
        if out.len() > max {
            return Err(format!(
                "{slug} has more than {} documents, more than pull takes from one \
                 collection; raise --max-documents, or name the others with --collection to \
                 pull without it",
                thousands(max)
            )
            .into());
        }
        if !more {
            return Ok(out);
        }
        let Some(next) = v.get("nextCursor").and_then(Value::as_str) else {
            return Err(format!("GET /api/{slug} has a next page but no nextCursor").into());
        };
        // A server answering one cursor again would page forever.
        if !seen.insert(next.to_owned()) {
            return Err(format!("GET /api/{slug} answered the same nextCursor twice").into());
        }
        after = Some(next.to_owned());
    }
}

/// `n` with a space between each three digits, as `100 000`.
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// Global `slug`'s copies, or `None` when there's nothing stored to pull.
async fn global(client: &Client, r: &Remote, slug: &str) -> Result<Option<Copies>, Why> {
    let seg = client::segment(slug).map_err(|Fatal(why)| Why::File(why))?;
    let get = |path: String| async move {
        match client.get_json(&path).await {
            Ok(Value::Object(m)) => Ok(Some(m)),
            Ok(_) => Err(Why::File(format!(
                "GET /api/globals/{slug} answered without a document"
            ))),
            Err(Failure::Status { status: 404, .. }) => Ok(None),
            Err(e) => Err(failed(client, "GET", &path, e)),
        }
    };
    let base = format!("api/globals/{seg}?depth=0");
    let Some(draft) = get(format!("{base}{}", draft_param(r))).await? else {
        return Ok(None);
    };
    let published = match (r.drafts, r.schema.drafts()) {
        (true, _) => {
            let p = get(format!("{base}&draft=false")).await?;
            let id = |d: &Map<String, Value>| d.get("id").and_then(Value::as_str).and_then(as_id);
            if id(&draft).is_none() && p.as_ref().is_some_and(|p| id(p).is_some()) {
                return Err(Why::File(format!(
                    "GET /api/globals/{slug} answered a draft without an id"
                )));
            }
            p.filter(|p| id(p) == id(&draft))
        }
        (false, true) => Some(draft.clone()),
        (false, false) => None,
    };
    Ok(Some((draft, published)))
}

/// Whether `f` is input a file can carry: not computed, virtual or a join, which the server
/// fills on read.
fn is_input(f: &Field) -> bool {
    !f.computed && f.virtual_path.is_none() && !matches!(f.kind, FieldKind::Join { .. })
}

/// `v` without what isn't input, at any depth.
fn prune(fields: &[Field], v: &mut Value) {
    let Value::Object(o) = v else { return };
    for f in data_fields(fields).iter() {
        if !is_input(f) {
            o.remove(&f.name);
            continue;
        }
        match (&f.kind, o.get_mut(&f.name)) {
            (FieldKind::Group { fields }, Some(g)) => prune(fields, g),
            (FieldKind::Array { fields, .. }, Some(Value::Array(rows))) => {
                rows.iter_mut().for_each(|row| prune(fields, row))
            }
            (kind @ FieldKind::Blocks { .. }, Some(Value::Array(rows))) => {
                for row in rows {
                    let b = row
                        .get("blockType")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    if let Some(b) = kind.block(&b) {
                        prune(&b.fields, row);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The input fields of `doc`, in schema order: built-ins and server-set upload fields left
/// out, and what isn't input at any depth.
fn input<'a>(schema: &'a CollectionSchema, doc: &Map<String, Value>) -> Vec<(&'a str, Value)> {
    let upload = schema.upload.is_some();
    let mut v = Value::Object(doc.clone());
    prune(schema.data(), &mut v);
    let Value::Object(mut o) = v else {
        unreachable!("prune keeps an object an object")
    };
    let fields = schema.data().iter();
    let fields = fields.filter(|f| !(upload && SERVER_SET.contains(&f.name.as_str())));
    let mut out: Vec<(&str, Value)> = fields
        .filter_map(|f| Some((f.name.as_str(), o.remove(&f.name)?)))
        .collect();
    // A user's email is an auth built-in, not a schema field; the copy keeps it.
    if schema.slug == "users"
        && let Some(email) = o.remove("email")
    {
        out.insert(0, ("email", email));
    }
    out
}

/// The `.json` file of document `id` (spec D10): `id`, `_status` where the collection has
/// drafts, its input fields in schema order, then `_published` where the published copy
/// differs; two-space indent and a trailing newline.
pub fn to_json(
    schema: &CollectionSchema,
    draft: &Map<String, Value>,
    published: Option<&Map<String, Value>>,
    id: Uuid,
) -> String {
    let mut top: Vec<(&str, Value)> = vec![("id", id.to_string().into())];
    if schema.drafts() {
        let status = if published.is_some() {
            "published"
        } else {
            "draft"
        };
        top.push(("_status", status.into()));
    }
    let fields = input(schema, draft);
    let whole = published.and_then(|p| published_copy(schema, &fields, p));
    top.extend(fields);
    let mut out = object(&top, schema.data(), "");
    if let Some(whole) = whole {
        // `object` ends `\n}`: `_published` goes in before it.
        out.truncate(out.len() - 2);
        out.push_str(&format!(
            ",\n  \"_published\": {}\n}}",
            object(&whole, schema.data(), "  ")
        ));
    }
    out + "\n"
}

/// `published` as `_published` holds it, or `None` where it has the draft's `fields`. Whole:
/// every field either copy has, nulls included, so a restore leaves nothing of the draft
/// behind.
fn published_copy<'a>(
    schema: &'a CollectionSchema,
    fields: &[(&str, Value)],
    published: &Map<String, Value>,
) -> Option<Vec<(&'a str, Value)>> {
    let theirs = input(schema, published);
    let value = |of: &[(&str, Value)], n: &str| {
        let v = of.iter().find(|(k, _)| *k == n);
        v.map_or(Value::Null, |(_, v)| v.clone())
    };
    let names = (schema.data().iter().map(|f| f.name.as_str()))
        .filter(|n| fields.iter().chain(&theirs).any(|(k, _)| k == n));
    let whole: Vec<_> = names
        .map(|n| (n, value(&theirs, n), value(fields, n)))
        .collect();
    whole
        .iter()
        .any(|(_, theirs, mine)| theirs != mine)
        .then(|| whole.into_iter().map(|(n, v, _)| (n, v)).collect())
}

/// `entries` as a JSON object in their order, its lines indented by `indent`; it ends
/// `\n<indent>}`. The objects in each are written in the order of its field in `fields`.
fn object(entries: &[(&str, Value)], fields: &[Field], indent: &str) -> String {
    let fields = data_fields(fields);
    let mut out = String::from("{\n");
    for (i, (k, v)) in entries.iter().enumerate() {
        let kind = fields.iter().find(|f| f.name == *k).map(|f| &f.kind);
        let value = serde_json::to_string_pretty(&Ordered(v, kind))
            .expect("a JSON value always serialises")
            .replace('\n', &format!("\n{indent}  "));
        let key = serde_json::to_string(k).expect("a string always serialises");
        let comma = if i + 1 < entries.len() { "," } else { "" };
        out.push_str(&format!("{indent}  {key}: {value}{comma}\n"));
    }
    out.push_str(indent);
    out.push('}');
    out
}

/// A value of a field of kind `.1`, serialized with its groups' and rows' keys in schema
/// order (`in_order`).
struct Ordered<'a>(&'a Value, Option<&'a FieldKind>);

impl serde::Serialize for Ordered<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let rows = self
            .1
            .filter(|k| matches!(k, FieldKind::Array { .. } | FieldKind::Blocks { .. }));
        match self.0 {
            Value::Array(items) if rows.is_some() => {
                s.collect_seq(items.iter().map(|v| Ordered(v, rows)))
            }
            Value::Object(o) => match self.1.and_then(|k| super::object_fields(k, o)) {
                Some((fields, own)) => {
                    let fields = data_fields(fields);
                    let entries = super::in_order(&fields, own, o).into_iter();
                    s.collect_map(entries.map(|(k, v, f)| (k, Ordered(v, f.map(|f| &f.kind)))))
                }
                None => self.0.serialize(s),
            },
            v => v.serialize(s),
        }
    }
}

/// Writes `bytes` to `rel` under `dir` (spec D14): each folder made under `dir` and checked
/// to be a real folder, never a link; an existing link or non-file at the target refused;
/// written to a temp file in the same folder, created exclusively with mode 0666 so the
/// umask applies, then renamed over the target (a rename replaces a link, never follows it).
pub fn write_file(dir: &Path, rel: &Path, bytes: &[u8]) -> Result<Metadata, String> {
    let (temp, mut file) = Temp::open(dir, rel)?;
    file.write_all(bytes)
        .map_err(|e| format!("couldn't write it: {e}"))?;
    temp.keep()
}

/// A temp file beside the file it becomes, removed when dropped unless kept.
struct Temp {
    path: PathBuf,
    target: PathBuf,
}

impl Temp {
    /// The temp file for `rel` under `dir`, open for writing: see [`write_file`].
    fn open(dir: &Path, rel: &Path) -> Result<(Temp, fs::File), String> {
        let mut folder = dir.to_path_buf();
        let parent = rel.parent().unwrap_or(Path::new(""));
        for seg in parent.components() {
            let std::path::Component::Normal(seg) = seg else {
                return Err(format!("{} isn't a path inside the folder", rel.display()));
            };
            folder.push(seg);
            if let Err(e) = fs::create_dir(&folder)
                && e.kind() != ErrorKind::AlreadyExists
            {
                return Err(format!("couldn't make {}: {e}", folder.display()));
            }
            match fs::symlink_metadata(&folder) {
                Ok(m) if m.is_dir() => {}
                Ok(_) => return Err(format!("{} isn't a folder; not written", folder.display())),
                Err(e) => return Err(format!("couldn't read {}: {e}", folder.display())),
            }
        }
        let name = rel.file_name().ok_or("no file name")?;
        let target = folder.join(name);
        match fs::symlink_metadata(&target) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err("a link is there; pull doesn't follow links".into());
            }
            Ok(m) if !m.is_file() => return Err("something other than a file is there".into()),
            _ => {}
        }
        // Every folder was checked above, but by path: one swapped for a link between that
        // check and the open below is followed, as with the twin's removal.
        // shortcut: path checks narrow but can't close the swap window without openat on the
        // checked folder; upgrade if libc is ever allowed
        let path = folder.join(format!("{TEMP}{}", Uuid::new_v4().simple()));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o666)
            .open(&path)
            .map_err(|e| format!("couldn't write it: {e}"))?;
        Ok((Temp { path, target }, file))
    }

    /// Renames the temp file over its target (a rename replaces a link, never follows it).
    fn keep(mut self) -> Result<Metadata, String> {
        let path = std::mem::take(&mut self.path);
        if let Err(e) = fs::rename(&path, &self.target) {
            let _ = fs::remove_file(&path);
            return Err(format!("couldn't write it: {e}"));
        }
        fs::symlink_metadata(&self.target).map_err(|e| format!("couldn't read it back: {e}"))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if !self.path.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Removes pull's own temp files older than a day from `folder`: regular files only, by
/// their one prefix, nothing else (spec D14). Errors are ignored: a leftover costs nothing.
pub fn sweep(folder: &Path) {
    // A link to a folder is followed by `read_dir`: sweep only a real one, as pull writes.
    if !fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir()) {
        return;
    }
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    let day_ago = SystemTime::now() - Duration::from_secs(24 * 60 * 60);
    for e in entries.flatten() {
        if !e.file_name().to_string_lossy().starts_with(TEMP) {
            continue;
        }
        let path = e.path();
        if let Ok(m) = fs::symlink_metadata(&path)
            && m.is_file()
            && m.modified().is_ok_and(|t| t < day_ago)
        {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use serde::Deserialize;
    use serde_json::json;

    use super::*;

    const ID: Uuid = Uuid::from_u128(0x0193_0000_0000_7000_8000_0000_0000_0001);

    fn schema(v: Value) -> CollectionSchema {
        CollectionSchema::deserialize(v).unwrap()
    }

    fn map(v: Value) -> Map<String, Value> {
        let Value::Object(m) = v else { panic!("{v}") };
        m
    }

    fn posts() -> CollectionSchema {
        schema(
            json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
                {"name": "seo", "type": "group", "fields": [
                    {"name": "robots", "type": "text"}, {"name": "about", "type": "text"},
                ]},
                {"name": "author", "type": "relationship", "relationTo": "authors"},
                {"name": "authorName", "type": "text", "virtual": "author.name"},
            ]}),
        )
    }

    #[test]
    fn keys_follow_schema_order_with_a_trailing_newline() {
        let notes = schema(json!({"slug": "notes", "fields": [
            {"name": "zeta", "type": "text"},
            {"name": "alpha", "type": "number"},
            {"name": "links", "type": "array", "fields": [
                {"name": "url", "type": "text"}, {"name": "label", "type": "text"},
            ]},
        ]}));
        let doc = map(json!({
            "alpha": 1, "createdAt": "2026-12-03T00:00:00Z", "updatedAt": "x",
            "publishedAt": "x", "_status": "published", "id": ID.to_string(),
            "links": [{"id": "r1", "url": "https://example.com", "label": "l"}], "zeta": "z",
        }));
        // A row's keys too: its `id`, then its fields in schema order.
        assert_eq!(
            to_json(&notes, &doc, None, ID),
            format!(
                "{{\n  \"id\": \"{ID}\",\n  \"zeta\": \"z\",\n  \"alpha\": 1,\n  \"links\": [\n    \
                 {{\n      \"id\": \"r1\",\n      \"url\": \"https://example.com\",\n      \
                 \"label\": \"l\"\n    }}\n  ]\n}}\n"
            )
        );
    }

    #[test]
    fn pull_writes_status_and_published_in_json() {
        let draft = map(json!({
            "id": ID.to_string(), "title": "New", "slug": "hi", "seo": {"robots": "index"},
            "author": null, "authorName": "Ann", "createdAt": "x", "updatedAt": "x",
            "_status": "draft",
        }));
        // Never published: a draft, and no `_published`.
        let text = to_json(&posts(), &draft, None, ID);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            v,
            json!({"id": ID.to_string(), "_status": "draft", "title": "New", "slug": "hi",
                "seo": {"robots": "index"}, "author": null})
        );
        // Published and the same: no `_published`.
        let v: Value = serde_json::from_str(&to_json(&posts(), &draft, Some(&draft), ID)).unwrap();
        assert_eq!(v["_status"], "published");
        assert!(v.get("_published").is_none(), "{v}");

        // Published and different: `_published` whole, built-ins and virtuals left out,
        // a field only the draft has written as null.
        let published = map(json!({
            "id": ID.to_string(), "title": "Old", "slug": "hi",
            "seo": {"robots": "index", "about": "a"}, "authorName": "Ann",
            "createdAt": "x", "updatedAt": "x", "publishedAt": "x", "_status": "published",
        }));
        let text = to_json(&posts(), &draft, Some(&published), ID);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["_status"], "published");
        assert_eq!(
            v["_published"],
            json!({"title": "Old", "slug": "hi", "seo": {"robots": "index", "about": "a"},
                "author": null})
        );
        assert!(text.ends_with("  }\n}\n"), "{text}");
        let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
        assert!(
            !text.contains("createdAt") && !text.contains("authorName"),
            "{text}"
        );
        assert_eq!(keys.len(), 7, "{text}");
        // `_published` comes last, after the fields.
        assert!(text.find("\"author\"").unwrap() < text.find("\"_published\"").unwrap());

        // No drafts: no `_status`.
        let plain = schema(json!({"slug": "n", "fields": [{"name": "title", "type": "text"}]}));
        let v: Value = serde_json::from_str(&to_json(&plain, &draft, None, ID)).unwrap();
        assert_eq!(v, json!({"id": ID.to_string(), "title": "New"}));
    }

    #[test]
    fn upload_built_ins_and_joins_are_left_out() {
        let media = schema(json!({"slug": "media", "upload": true, "fields": [
            {"name": "alt", "type": "text"},
            {"name": "posts", "type": "join", "collection": "posts", "on": "cover"},
        ]}));
        let doc = map(json!({
            "id": ID.to_string(), "alt": "A", "filename": "a.png", "mimeType": "image/png",
            "filesize": 3, "width": 1, "height": 1, "url": "/x", "sha256": "h",
            "storedSha256": "h", "posts": {"docs": []},
        }));
        let v: Value = serde_json::from_str(&to_json(&media, &doc, None, ID)).unwrap();
        assert_eq!(v, json!({"id": ID.to_string(), "alt": "A"}));
    }

    #[test]
    fn temp_files_get_the_umask_and_old_ones_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        let meta = write_file(dir.path(), Path::new("posts/a.json"), b"{}\n").unwrap();
        assert_eq!(fs::read(dir.path().join("posts/a.json")).unwrap(), b"{}\n");
        // The mode a plain create gets (0666 less the umask): never executable.
        let plain = dir.path().join("plain");
        fs::File::create(&plain).unwrap();
        let want = fs::metadata(&plain).unwrap().permissions().mode() & 0o777;
        assert_eq!(meta.permissions().mode() & 0o777, want);
        assert_eq!(want & 0o111, 0);
        // Overwritten in place, and no temp file left behind.
        write_file(dir.path(), Path::new("posts/a.json"), b"[]\n").unwrap();
        assert_eq!(fs::read(dir.path().join("posts/a.json")).unwrap(), b"[]\n");
        let names = |d: &Path| {
            let mut n: Vec<String> = (fs::read_dir(d).unwrap().flatten())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            n.sort();
            n
        };
        assert_eq!(names(&dir.path().join("posts")), ["a.json"]);

        let posts = dir.path().join("posts");
        let old = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
        for name in [
            ".tachyon-pull-old",
            ".tachyon-other",
            ".tachyon-pull-new",
            "keep.json",
        ] {
            let f = fs::File::create(posts.join(name)).unwrap();
            if name != ".tachyon-pull-new" {
                f.set_modified(old).unwrap();
            }
        }
        // A folder and a link by that prefix are never touched.
        fs::create_dir(posts.join(".tachyon-pull-dir")).unwrap();
        std::os::unix::fs::symlink(posts.join("keep.json"), posts.join(".tachyon-pull-link"))
            .unwrap();
        sweep(&posts);
        assert_eq!(
            names(&posts),
            [
                ".tachyon-other",
                ".tachyon-pull-dir",
                ".tachyon-pull-link",
                ".tachyon-pull-new",
                "a.json",
                "keep.json"
            ]
        );
    }

    #[test]
    fn a_symlinked_folder_is_never_swept() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let old = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
        let f = fs::File::create(outside.join(".tachyon-pull-old")).unwrap();
        f.set_modified(old).unwrap();
        let posts = dir.path().join("posts");
        std::os::unix::fs::symlink(&outside, &posts).unwrap();
        sweep(&posts);
        assert!(outside.join(".tachyon-pull-old").exists());
    }

    #[test]
    fn a_symlinked_folder_or_target_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("posts")).unwrap();
        let err = write_file(dir.path(), Path::new("posts/a.json"), b"x").unwrap_err();
        assert!(err.contains("isn't a folder"), "{err}");
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);

        fs::create_dir(dir.path().join("pages")).unwrap();
        let secret = outside.path().join("secret");
        fs::write(&secret, "keep").unwrap();
        std::os::unix::fs::symlink(&secret, dir.path().join("pages/a.json")).unwrap();
        let err = write_file(dir.path(), Path::new("pages/a.json"), b"x").unwrap_err();
        assert!(err.contains("link"), "{err}");
        assert_eq!(fs::read_to_string(&secret).unwrap(), "keep");
        // Nothing left behind in the folder but the link.
        assert_eq!(fs::read_dir(dir.path().join("pages")).unwrap().count(), 1);

        // A folder where the file goes is refused too, and `..` never climbs out.
        fs::create_dir(dir.path().join("pages/b.json")).unwrap();
        assert!(write_file(dir.path(), Path::new("pages/b.json"), b"x").is_err());
        assert!(write_file(dir.path(), Path::new("../x/a.json"), b"x").is_err());
    }

    /// A stub listing `api/posts`: each request's query goes to `answer`.
    async fn listing(
        answer: impl Fn(&str) -> axum::response::Response + Clone + Send + Sync + 'static,
    ) -> (Client, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use axum::extract::RawQuery;
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let s = seen.clone();
        let app = axum::Router::new().route(
            "/api/posts",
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

    fn remote() -> Remote {
        Remote {
            schema: schema(json!({"slug": "posts", "fields": [{"name": "t", "type": "text"}]})),
            drafts: false,
            access: json!({"read": true}),
        }
    }

    fn docs(n: usize, from: usize) -> Value {
        (from..from + n)
            .map(|i| json!({"id": Uuid::from_u128(i as u128).to_string()}))
            .collect()
    }

    #[tokio::test]
    async fn a_page_over_the_cap_halves_the_limit() {
        use axum::response::IntoResponse;
        let (client, seen) = listing(|q| {
            if q.starts_with("limit=100&") || q.starts_with("limit=50&") {
                // Over the client's cap.
                vec![b' '; crate::client::MAX_JSON + 1].into_response()
            } else if q.contains("after=") {
                axum::Json(json!({"docs": docs(1, 25), "hasNextPage": false})).into_response()
            } else {
                axum::Json(json!({"docs": docs(25, 0), "hasNextPage": true, "nextCursor": "c+1/"}))
                    .into_response()
            }
        })
        .await;
        let got = list(&client, &remote(), "posts", Limits::of(MAX_DOCS))
            .await
            .ok()
            .unwrap();
        assert_eq!(got.len(), 26);
        assert_eq!(
            *seen.lock().unwrap(),
            [
                "limit=100&depth=0",
                "limit=50&depth=0",
                "limit=25&depth=0",
                "limit=25&depth=0&after=c%2B1%2F"
            ]
        );
    }

    #[tokio::test]
    async fn a_repeated_cursor_ends_the_collection() {
        let (client, _) = listing(|_| {
            use axum::response::IntoResponse;
            axum::Json(json!({"docs": docs(1, 0), "hasNextPage": true, "nextCursor": "same"}))
                .into_response()
        })
        .await;
        let Err(Why::File(why)) = list(&client, &remote(), "posts", Limits::of(MAX_DOCS)).await
        else {
            panic!("a repeated cursor was paged");
        };
        assert_eq!(why, "GET /api/posts answered the same nextCursor twice");
    }

    #[tokio::test]
    async fn empty_pages_with_new_cursors_end_the_collection() {
        let page = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (client, _) = listing(move |_| {
            use axum::response::IntoResponse;
            let n = page.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            axum::Json(json!({"docs": [], "hasNextPage": true, "nextCursor": n.to_string()}))
                .into_response()
        })
        .await;
        let r = remote();
        let listed = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            list(&client, &r, "posts", Limits::of(MAX_DOCS)),
        );
        let Ok(Err(Why::File(why))) = listed.await else {
            panic!("empty pages were paged");
        };
        assert_eq!(
            why,
            "GET /api/posts answered an empty page with a next page"
        );
    }

    #[tokio::test]
    async fn max_documents_moves_the_cap_and_the_memory_with_it() {
        let serve = || {
            let page = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            listing(move |_| {
                use axum::response::IntoResponse;
                let n = page.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                axum::Json(json!({"docs": docs(100, n * 100), "hasNextPage": n < 2,
                    "nextCursor": n.to_string()}))
                .into_response()
            })
        };
        let (client, _) = serve().await;
        let Err(Why::File(why)) = list(&client, &remote(), "posts", Limits::of(250)).await else {
            panic!("more than 250 documents were listed");
        };
        assert!(
            why.starts_with("posts has more than 250 documents"),
            "{why}"
        );
        let (client, _) = serve().await;
        let got = list(&client, &remote(), "posts", Limits::of(300)).await;
        assert_eq!(got.ok().unwrap().len(), 300);

        assert_eq!(Limits::of(1).budget, BUDGET);
        assert_eq!(Limits::of(MAX_DOCS).budget, BUDGET);
        assert_eq!(Limits::of(MAX_DOCS + 1).budget, 2 * BUDGET);
        assert_eq!(Limits::of(1_000_000).budget, 10 * BUDGET);
        assert_eq!(thousands(100_000), "100 000");
        assert_eq!(thousands(1_234_567), "1 234 567");
        assert_eq!(thousands(999), "999");
    }

    #[tokio::test]
    async fn past_100_000_documents_the_collection_fails() {
        let page = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (client, _) = listing(move |_| {
            use axum::response::IntoResponse;
            let n = page.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            axum::Json(json!({"docs": docs(100, n * 100), "hasNextPage": true,
                "nextCursor": n.to_string()}))
            .into_response()
        })
        .await;
        let Err(Why::File(why)) = list(&client, &remote(), "posts", Limits::of(MAX_DOCS)).await
        else {
            panic!("more than 100 000 documents were listed");
        };
        assert_eq!(
            why,
            "posts has more than 100 000 documents, more than pull takes from one collection; \
             raise --max-documents, or name the others with --collection to pull without it"
        );
    }

    #[tokio::test]
    async fn past_the_byte_budget_the_collection_fails() {
        let page = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (client, _) = listing(move |_| {
            use axum::response::IntoResponse;
            let n = page.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let id = Uuid::from_u128(n as u128).to_string();
            // About 600 KB a page: the second runs past a 1 MiB budget.
            axum::Json(json!({"docs": [{"id": id, "t": "a".repeat(600_000)}],
                "hasNextPage": n < 3, "nextCursor": n.to_string()}))
            .into_response()
        })
        .await;
        let Err(Why::File(why)) = list(
            &client,
            &remote(),
            "posts",
            Limits {
                docs: MAX_DOCS,
                budget: 1 << 20,
            },
        )
        .await
        else {
            panic!("the budget was passed");
        };
        assert_eq!(
            why,
            "posts: its documents need more than 1 MiB of memory, more than pull holds for one \
             collection"
        );
        // Under the budget, the same listing is pulled whole.
        let r = remote();
        assert_eq!(
            list(&client, &r, "posts", Limits::of(MAX_DOCS))
                .await
                .ok()
                .unwrap()
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn the_budget_weighs_what_is_held_not_the_wire() {
        // 100 000 zeros: 200 KB on the wire, over 3 MB once parsed.
        let (client, _) = listing(|_| {
            use axum::response::IntoResponse;
            let id = Uuid::from_u128(1).to_string();
            axum::Json(json!({"docs": [{"id": id, "t": vec![0; 100_000]}],
                "hasNextPage": false}))
            .into_response()
        })
        .await;
        let Err(Why::File(why)) = list(
            &client,
            &remote(),
            "posts",
            Limits {
                docs: MAX_DOCS,
                budget: 1 << 20,
            },
        )
        .await
        else {
            panic!("the parsed answer was weighed by its wire size");
        };
        assert!(
            why.starts_with("posts: its documents need more than 1 MiB of memory"),
            "{why}"
        );

        // Drafts the key can't read: each document is held twice, and both count.
        let (client, _) = listing(|_| {
            use axum::response::IntoResponse;
            let id = Uuid::from_u128(1).to_string();
            axum::Json(json!({"docs": [{"id": id, "t": "a".repeat(600_000)}],
                "hasNextPage": false}))
            .into_response()
        })
        .await;
        let r = Remote {
            schema: schema(json!({"slug": "posts", "versions": {"drafts": true},
                "fields": [{"name": "t", "type": "text"}]})),
            drafts: false,
            access: json!({"read": true}),
        };
        let Err(Why::File(why)) = list(
            &client,
            &r,
            "posts",
            Limits {
                docs: MAX_DOCS,
                budget: 1 << 20,
            },
        )
        .await
        else {
            panic!("the published copy, a clone, wasn't counted");
        };
        assert!(
            why.starts_with("posts: its documents need more than 1 MiB of memory"),
            "{why}"
        );
    }

    #[tokio::test]
    async fn the_published_copy_is_joined_by_id_not_its_spelling() {
        let (client, _) = listing(|q| {
            use axum::response::IntoResponse;
            // The published pass spells the same id in upper case.
            let id = "0193abcd-0000-7000-8000-00000000000f";
            let id = match q.contains("draft=false") {
                true => id.to_uppercase(),
                false => id.to_owned(),
            };
            axum::Json(json!({"docs": [{"id": id, "t": "x"}], "hasNextPage": false}))
                .into_response()
        })
        .await;
        let r = Remote {
            schema: schema(json!({"slug": "posts", "versions": {"drafts": true},
                "fields": [{"name": "t", "type": "text"}]})),
            drafts: true,
            access: json!({"read": true}),
        };
        let got = list(&client, &r, "posts", Limits::of(MAX_DOCS))
            .await
            .ok()
            .unwrap();
        assert_eq!(got.len(), 1);
        assert!(got[0].1.is_some(), "the published copy wasn't joined");
    }

    #[test]
    fn markdown_and_files_get_as_far_as_the_server() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let args = PullArgs {
            dir: "x".into(),
            client: ClientArgs { server: None },
            markdown: true,
            files: true,
            collections: vec![],
            globals: false,
            max_documents: MAX_DOCS as u64,
            filters: vec![],
            fields: None,
            sort: None,
            limit: None,
        };
        let Err(Fatal(why)) = rt.block_on(run(&args)) else {
            panic!("ran without a server");
        };
        assert_eq!(
            why,
            "set --server or TACHYON_SERVER to the server's address"
        );
    }

    mod twins {
        use std::collections::BTreeMap;

        use super::*;
        use crate::content::{Remote, Site};

        /// A site of the one collection `schema`, readable whole.
        fn site(schema: CollectionSchema) -> Site {
            Site {
                collections: BTreeMap::from([(
                    schema.slug.clone(),
                    Remote {
                        schema,
                        drafts: false,
                        access: json!({"read": true}),
                    },
                )]),
                globals: BTreeMap::new(),
                allow_id_on_create: false,
            }
        }

        #[test]
        fn an_uploaded_notes_md_with_a_sidecar_stays() {
            let site = site(schema(json!({"slug": "media", "upload": true, "fields": [
                {"name": "alt", "type": "text"},
            ]})));
            let dir = tempfile::tempdir().unwrap();
            let d = dir.path();
            fs::create_dir(d.join("media")).unwrap();
            // An upload: `notes.md` with its sidecar, carrying the id being written.
            fs::write(d.join("media/notes.md"), format!("---\nid: {ID}\n---\n")).unwrap();
            fs::write(
                d.join("media/notes.md.json"),
                format!("{{\"id\": \"{ID}\"}}"),
            )
            .unwrap();
            let mut run = Run::new(d);
            run.twin(&site, Path::new("media/notes.json"), ID, true);
            assert!(d.join("media/notes.md").is_file());
            assert!(run.noted.is_empty());
            // Without its sidecar it's a document with that id, pull's own: removed.
            fs::remove_file(d.join("media/notes.md.json")).unwrap();
            run.twin(&site, Path::new("media/notes.json"), ID, true);
            assert!(!d.join("media/notes.md").exists());
        }

        #[test]
        fn an_uploads_sidecar_is_never_a_twin() {
            let site = site(schema(json!({"slug": "media", "upload": true, "fields": [
                {"name": "alt", "type": "text"},
            ]})));
            let dir = tempfile::tempdir().unwrap();
            let d = dir.path();
            fs::create_dir(d.join("media")).unwrap();
            // The upload `x` and its sidecar, which carries the id being written as `x.md`.
            fs::write(d.join("media/x"), "bytes").unwrap();
            let sidecar = format!("{{\"id\": \"{ID}\"}}\n");
            fs::write(d.join("media/x.json"), &sidecar).unwrap();
            let mut run = Run::new(d);
            run.twin(&site, Path::new("media/x.md"), ID, true);
            assert_eq!(fs::read_to_string(d.join("media/x.json")).unwrap(), sidecar);
            assert!(run.noted.is_empty());
            // Without its upload it's a document with that id, pull's own: removed.
            fs::remove_file(d.join("media/x")).unwrap();
            run.twin(&site, Path::new("media/x.md"), ID, true);
            assert!(!d.join("media/x.json").exists());
        }

        #[test]
        fn a_twin_that_cant_be_removed_fails_the_run_but_not_a_document() {
            let site = site(posts());
            let dir = tempfile::tempdir().unwrap();
            let d = dir.path();
            let mut run = Run::new(d);
            run.save(&site, Path::new("posts/a.json"), ID, false, b"{}\n");
            fs::write(d.join("posts/a.md"), format!("---\nid: {ID}\n---\n")).unwrap();
            // A folder that can't be written to: the twin can't be removed.
            let posts = d.join("posts");
            fs::set_permissions(&posts, fs::Permissions::from_mode(0o555)).unwrap();
            run.twin(&site, Path::new("posts/a.json"), ID, false);
            fs::set_permissions(&posts, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(d.join("posts/a.md").is_file(), "running as root?");
            assert_eq!(run.summary(), "pulled 1: 1 written, 0 failed");
            assert_eq!(run.exit(), Exit::Failed);
        }
    }
}
