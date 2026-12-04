//! The walk: which files under a push folder are content, and reading them (spec D3, D14).

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, FileType};
use std::io::{ErrorKind, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

use crate::client::Fatal;

/// One thing the walk found. Paths are relative to the walked folder.
#[derive(Debug, PartialEq)]
pub enum Entry {
    Document {
        collection: String,
        path: PathBuf,
    },
    Upload {
        collection: String,
        file: PathBuf,
        sidecar: Option<PathBuf>,
    },
    Skipped {
        path: PathBuf,
        why: String,
    },
}

/// What the walk found, plus how many hidden names it passed over.
#[derive(Debug, PartialEq)]
pub struct Walk {
    pub entries: Vec<Entry>,
    pub hidden: usize,
    /// Files in a document collection's folder that are neither `.md` nor `.json`: images
    /// a document may point at, which push reads only through one (D7).
    pub others: Vec<PathBuf>,
}

/// The walk goes at most this many folders deep, counting the collection's own folder;
/// a folder past it is listed and skipped, so a pathological tree can't exhaust the stack.
pub const MAX_DEPTH: usize = 32;

/// `.md` and `.json` files are read only up to this many bytes (spec D14).
pub const TEXT_CAP: u64 = 2 * 1024 * 1024;

const SYMLINK: &str = "a symlink; content push doesn't follow them";

/// Walks `dir`: each top-level folder is a collection (only those in `only`, when it isn't
/// empty). Never follows a symlink below `dir`. A folder that can't be read stops the run.
pub fn walk(dir: &Path, only: &[String], is_upload: &dyn Fn(&str) -> bool) -> Result<Walk, Fatal> {
    let mut w = Walker {
        dir,
        is_upload,
        out: Walk {
            entries: Vec::new(),
            hidden: 0,
            others: Vec::new(),
        },
    };
    // `dir` itself is the user's own choice, so it may be a link; nothing under it may.
    for (name, kind) in read_folder(dir, Path::new(""), true)? {
        if hidden(&name, false) {
            if only.is_empty() {
                w.out.hidden += 1;
            }
            continue;
        }
        let rel = PathBuf::from(&name);
        let Some(collection) = name.to_str() else {
            if only.is_empty() {
                w.skip(&rel, "its name isn't UTF-8");
            }
            continue;
        };
        if !only.is_empty() && !only.iter().any(|c| c == collection) {
            continue;
        }
        if kind.is_symlink() {
            w.skip(&rel, SYMLINK);
        } else if kind.is_dir() {
            w.folder(&rel, collection, 1)?;
        } else {
            w.skip(&rel, "no collection: put it in a folder named after one");
        }
    }
    Ok(w.out)
}

/// Reads `dir/rel` as text: no symlink anywhere on the way, at most 2 MiB, UTF-8.
pub fn read_text(dir: &Path, rel: &Path) -> Result<String, String> {
    let shown = rel.display();
    let (file, meta) = open_inside(dir, rel)?;
    let too_big = || format!("{shown} is over {} MiB", TEXT_CAP >> 20);
    if meta.len() > TEXT_CAP {
        return Err(too_big());
    }
    let mut bytes = Vec::new();
    // One byte past the cap, so a file that grew since the check is still caught.
    file.take(TEXT_CAP + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{shown}: {e}"))?;
    if bytes.len() as u64 > TEXT_CAP {
        return Err(too_big());
    }
    String::from_utf8(bytes).map_err(|_| format!("{shown} isn't UTF-8"))
}

/// Opens the local image `raw` names, from the file's folder `from` (relative to `dir`):
/// a Markdown destination (`markdown`), percent-encoded or not, or a front matter value,
/// the name as it is. The path is resolved by hand before
/// anything is read: it must stay under `dir` and pass the walk's hidden-name rule, then
/// [`open_inside`] refuses any symlink on the way (spec D7, D14). Returns the path relative
/// to `dir`, and the opened file with its own metadata.
pub fn open_local(
    dir: &Path,
    from: &Path,
    raw: &str,
    markdown: bool,
) -> Result<(PathBuf, File, fs::Metadata), String> {
    if raw.is_empty() {
        return Err("an image path can't be empty".into());
    }
    debug_assert!(from.is_relative(), "{} isn't relative", from.display());
    if raw.starts_with("media:") || tachyon_core::richtext::is_url(raw) {
        return Err(format!("{raw} isn't a local path"));
    }
    // Decoded once, before splitting, so `%2e%2e` and `%2f` meet the same checks as `..`
    // and `/`. A backslash is an ordinary character in a name on the platforms we ship.
    let decoded = match markdown {
        true => percent_decode(raw.as_bytes()),
        false => raw.as_bytes().to_vec(),
    };
    let outside = || format!("{raw} is outside {}", dir.display());
    if decoded.starts_with(b"/") {
        return Err(outside());
    }
    let mut parts: Vec<&[u8]> = Vec::new();
    let from = from.as_os_str().as_bytes();
    for part in from
        .split(|&b| b == b'/')
        .chain(decoded.split(|&b| b == b'/'))
    {
        match part {
            b"" | b"." => {}
            b".." => {
                parts.pop().ok_or_else(outside)?;
            }
            _ => parts.push(part),
        }
    }
    if parts.is_empty() {
        return Err(format!("{raw} isn't a file"));
    }
    let mut rel = PathBuf::new();
    for (i, part) in parts.iter().enumerate() {
        let name = OsStr::from_bytes(part);
        if hidden(name, i > 0) {
            let name = name.to_string_lossy();
            return Err(format!(
                "`{name}` is hidden from content push; images can't come from dot-files or folders"
            ));
        }
        rel.push(name);
    }
    let (file, meta) = open_checked(dir, &rel, raw, &format!("{raw} is a symlink"))?;
    Ok((rel, file, meta))
}

/// `%XX` to its byte; a `%` not followed by two hex digits stays as it is.
fn percent_decode(raw: &[u8]) -> Vec<u8> {
    let digit = |i: usize| raw.get(i).and_then(|&b| char::from(b).to_digit(16));
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        match (raw[i], digit(i + 1), digit(i + 2)) {
            (b'%', Some(hi), Some(lo)) => {
                out.push((hi * 16 + lo) as u8);
                i += 3;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

/// Opens the regular file `dir/rel` for reading, following no symlink on the way: every
/// component is checked with `symlink_metadata`, and the opened file must be the one checked
/// (device and inode). Returns the opened file's own metadata.
pub fn open_inside(dir: &Path, rel: &Path) -> Result<(File, fs::Metadata), String> {
    let shown = rel.display().to_string();
    open_checked(dir, rel, &shown, &format!("{shown}: {SYMLINK}"))
}

/// [`open_inside`], naming the file `shown` in errors and saying `symlink` for a link.
fn open_checked(
    dir: &Path,
    rel: &Path,
    shown: &str,
    symlink: &str,
) -> Result<(File, fs::Metadata), String> {
    let mut path = dir.to_path_buf();
    let mut meta = None;
    for part in rel.components() {
        let Component::Normal(part) = part else {
            return Err(format!("{shown} isn't a plain path inside the folder"));
        };
        path.push(part);
        let m = fs::symlink_metadata(&path).map_err(|e| match e.kind() {
            ErrorKind::NotFound | ErrorKind::NotADirectory => format!("{shown} doesn't exist"),
            _ => format!("{shown}: {e}"),
        })?;
        if m.file_type().is_symlink() {
            return Err(symlink.to_owned());
        }
        meta = Some(m);
    }
    let Some(meta) = meta.filter(fs::Metadata::is_file) else {
        return Err(format!("{shown} isn't a file"));
    };
    let file = open_nonblocking(&path).map_err(|e| format!("{shown}: {e}"))?;
    let opened = file.metadata().map_err(|e| format!("{shown}: {e}"))?;
    // What was opened must be the file just checked, not something swapped in since.
    if !opened.is_file() || (opened.dev(), opened.ino()) != (meta.dev(), meta.ino()) {
        return Err(format!("{shown} changed while it was being read"));
    }
    Ok((file, opened))
}

/// `O_NONBLOCK`, so a FIFO swapped in after the check can't hang the open; it doesn't change
/// reads of a regular file. Written out per platform, since `libc` is off limits.
#[cfg(target_os = "macos")]
const O_NONBLOCK: i32 = 0x4;
// Linux's generic value; mips and sparc use their own (alpha and parisc do too, but
// Rust has no target for either).
#[cfg(all(
    target_os = "linux",
    not(any(
        target_arch = "mips",
        target_arch = "mips64",
        target_arch = "mips32r6",
        target_arch = "mips64r6",
        target_arch = "sparc",
        target_arch = "sparc64",
    ))
))]
const O_NONBLOCK: i32 = 0o4000;
#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "mips",
        target_arch = "mips64",
        target_arch = "mips32r6",
        target_arch = "mips64r6"
    )
))]
const O_NONBLOCK: i32 = 0x80;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "sparc", target_arch = "sparc64")
))]
const O_NONBLOCK: i32 = 0x4000;
// Unknown here: 0 gives up the FIFO-swap protection, so a FIFO swapped in between the
// check and the open can hang the run. Linux and macOS are the release targets.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
const O_NONBLOCK: i32 = 0;

fn open_nonblocking(path: &Path) -> std::io::Result<File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
}

/// How many sidecars deep `name` is: 0 for a file, 1 for `X.json` beside `X`, 2 or more for
/// a sidecar's own sidecar, which nothing pairs with.
fn sidecar_depth(name: &str, files: &HashSet<&str>) -> usize {
    match name.strip_suffix(".json") {
        Some(stem) if files.contains(stem) => 1 + sidecar_depth(stem, files),
        _ => 0,
    }
}

struct Walker<'a> {
    dir: &'a Path,
    is_upload: &'a dyn Fn(&str) -> bool,
    out: Walk,
}

impl Walker<'_> {
    fn skip(&mut self, rel: &Path, why: &str) {
        let path = PathBuf::from(rel.to_string_lossy().into_owned());
        self.out.entries.push(Entry::Skipped {
            path,
            why: why.to_owned(),
        });
    }

    fn folder(&mut self, rel: &Path, collection: &str, depth: usize) -> Result<(), Fatal> {
        if depth > MAX_DEPTH {
            let why = format!("more than {MAX_DEPTH} folders deep; content push stops there");
            self.skip(rel, &why);
            return Ok(());
        }
        let items = read_folder(self.dir, rel, false)?;
        let upload = (self.is_upload)(collection);
        let files: HashSet<&str> = items
            .iter()
            .filter(|(_, k)| k.is_file())
            .filter_map(|(n, _)| n.to_str())
            .collect();
        for (name, kind) in &items {
            if hidden(name, true) {
                self.out.hidden += 1;
                continue;
            }
            let path = rel.join(name);
            let Some(name) = name.to_str() else {
                self.skip(&path, "its name isn't UTF-8");
                continue;
            };
            if kind.is_symlink() {
                self.skip(&path, SYMLINK);
                continue;
            }
            if kind.is_dir() {
                self.folder(&path, collection, depth + 1)?;
                continue;
            }
            if !kind.is_file() {
                self.skip(&path, "not a file or a folder");
                continue;
            }
            let text = name.ends_with(".md") || name.ends_with(".json");
            let collection = collection.to_owned();
            if !upload {
                // Other files are pushed only as images a document points at (D7).
                match text {
                    true => self.out.entries.push(Entry::Document { collection, path }),
                    false => self.out.others.push(path),
                }
                continue;
            }
            // Spec M4: `X.json` beside `X` is always `X`'s sidecar.
            match sidecar_depth(name, &files) {
                0 => {}
                1 => continue,
                _ => {
                    self.skip(&path, "a sidecar of a sidecar; only X.json beside X pairs");
                    continue;
                }
            }
            let sidecar = format!("{name}.json");
            let sidecar = files.contains(sidecar.as_str()).then(|| rel.join(sidecar));
            if sidecar.is_some() || !text {
                self.out.entries.push(Entry::Upload {
                    collection,
                    file: path,
                    sidecar,
                });
            } else {
                self.out.entries.push(Entry::Document { collection, path });
            }
        }
        Ok(())
    }
}

/// Dot-names and `_`-names, and `node_modules` (any case) below the first segment (spec D3).
pub fn hidden(name: &OsStr, below_top: bool) -> bool {
    let b = name.as_bytes();
    // Any case, by Unicode's rules: on a case-insensitive filesystem `Node_Modules` is the
    // same folder, and on APFS so is `node_moduleſ` (U+017F). Nothing folds onto `.` or `_`.
    let node_modules = match name.to_str() {
        Some(n) => n.to_uppercase() == "NODE_MODULES",
        None => b.eq_ignore_ascii_case(b"node_modules"),
    };
    b.starts_with(b".") || b.starts_with(b"_") || (below_top && node_modules)
}

/// The folder's entries by name, each typed from the entry itself, never through a link.
/// The folder must be the same real folder (device and inode) before and after the read.
fn read_folder(dir: &Path, rel: &Path, root: bool) -> Result<Vec<(OsString, FileType)>, Fatal> {
    let path = dir.join(rel);
    let shown = if root { dir.display() } else { rel.display() };
    let fail = |e: std::io::Error| Fatal(format!("can't read {shown}: {e}"));
    let look = |p: &Path| {
        if root {
            fs::metadata(p)
        } else {
            fs::symlink_metadata(p)
        }
    };
    let before = look(&path).map_err(fail)?;
    if !before.is_dir() {
        return Err(Fatal(format!("{shown} isn't a folder")));
    }
    let mut items = Vec::new();
    for item in fs::read_dir(&path).map_err(fail)? {
        let item = item.map_err(fail)?;
        items.push((item.file_name(), item.file_type().map_err(fail)?));
    }
    let after = look(&path).map_err(fail)?;
    if !after.is_dir() || (after.dev(), after.ino()) != (before.dev(), before.ino()) {
        return Err(Fatal(format!("{shown} changed while it was being read")));
    }
    items.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn put(root: &Path, rel: &str, body: &[u8]) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    fn doc(c: &str, p: &str) -> Entry {
        Entry::Document {
            collection: c.into(),
            path: p.into(),
        }
    }

    fn skipped(p: &str, why: &str) -> Entry {
        Entry::Skipped {
            path: p.into(),
            why: why.into(),
        }
    }

    fn none(_: &str) -> bool {
        false
    }

    fn run(root: &Path) -> Walk {
        walk(root, &[], &none).unwrap()
    }

    #[test]
    fn walk_maps_folders_to_collections() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), "posts/a.md", b"a");
        put(t.path(), "posts/deep/b.json", b"{}");
        put(t.path(), "posts/img/x.png", b"png");
        let w = run(t.path());
        assert_eq!(
            w.entries,
            [
                doc("posts", "posts/a.md"),
                doc("posts", "posts/deep/b.json")
            ]
        );
        assert_eq!(w.hidden, 0);
    }

    #[test]
    fn hidden_names_are_counted_not_listed() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), ".git/x", b"x");
        put(t.path(), "posts/_drafts/a.md", b"a");
        put(t.path(), "posts/node_modules/x.md", b"x");
        put(t.path(), "pages/Node_Modules/x.md", b"x");
        put(t.path(), "node_modules/a.md", b"a");
        let w = run(t.path());
        assert_eq!(w.entries, [doc("node_modules", "node_modules/a.md")]);
        assert_eq!(w.hidden, 4);
        assert!(hidden(OsStr::new("node_moduleſ"), true));
        assert!(!hidden(OsStr::new("node_moduleſ"), false));
    }

    #[test]
    fn symlinks_are_skipped_with_a_line() {
        let t = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        put(outside.path(), "secret.md", b"s");
        put(t.path(), "posts/a.md", b"a");
        std::os::unix::fs::symlink(
            outside.path().join("secret.md"),
            t.path().join("posts/b.md"),
        )
        .unwrap();
        std::os::unix::fs::symlink(outside.path(), t.path().join("posts/linked")).unwrap();
        std::os::unix::fs::symlink(outside.path(), t.path().join("pages")).unwrap();
        let w = run(t.path());
        let why = "a symlink; content push doesn't follow them";
        assert_eq!(
            w.entries,
            [
                skipped("pages", why),
                doc("posts", "posts/a.md"),
                skipped("posts/b.md", why),
                skipped("posts/linked", why)
            ]
        );
        // read_text refuses a link too, even when asked for it by name.
        assert!(read_text(t.path(), Path::new("posts/b.md")).is_err());
        assert!(read_text(t.path(), Path::new("posts/linked/secret.md")).is_err());
    }

    #[test]
    fn top_level_files_are_skipped() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), "readme.md", b"r");
        put(t.path(), "posts/a.md", b"a");
        let w = run(t.path());
        assert_eq!(
            w.entries,
            [
                doc("posts", "posts/a.md"),
                skipped(
                    "readme.md",
                    "no collection: put it in a folder named after one"
                )
            ]
        );
    }

    #[test]
    fn upload_folders_pair_sidecars() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), "media/card.png", b"png");
        put(t.path(), "media/card.png.json", b"{}");
        put(t.path(), "media/bare.png", b"png");
        put(t.path(), "media/notes.md", b"n");
        put(t.path(), "media/doc.md", b"d");
        put(t.path(), "media/doc.md.json", b"{}");
        let w = walk(t.path(), &[], &|c| c == "media").unwrap();
        assert_eq!(
            w.entries,
            [
                Entry::Upload {
                    collection: "media".into(),
                    file: "media/bare.png".into(),
                    sidecar: None
                },
                Entry::Upload {
                    collection: "media".into(),
                    file: "media/card.png".into(),
                    sidecar: Some("media/card.png.json".into())
                },
                Entry::Upload {
                    collection: "media".into(),
                    file: "media/doc.md".into(),
                    sidecar: Some("media/doc.md.json".into())
                },
                doc("media", "media/notes.md"),
            ]
        );
    }

    #[test]
    fn non_utf8_names_are_listed() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), "posts/hello world.md", b"h");
        let bad = t
            .path()
            .join("posts")
            .join(std::ffi::OsStr::from_bytes(b"\xff.md"));
        // APFS refuses names that aren't UTF-8; only filesystems that take them can test this.
        let made = fs::write(&bad, b"x").is_ok();
        let w = run(t.path());
        let mut want = vec![doc("posts", "posts/hello world.md")];
        if made {
            want.push(skipped("posts/\u{fffd}.md", "its name isn't UTF-8"));
        }
        assert_eq!(w.entries, want);
    }

    #[test]
    fn oversize_and_non_utf8_files_fail() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), "posts/big.md", &vec![b'a'; 2 * 1024 * 1024 + 1]);
        put(t.path(), "posts/max.md", &vec![b'a'; 2 * 1024 * 1024]);
        put(t.path(), "posts/bad.md", b"\xff\xfe");
        put(t.path(), "posts/ok.md", b"hi");
        let big = read_text(t.path(), Path::new("posts/big.md")).unwrap_err();
        assert!(big.contains("2 MiB"), "{big}");
        assert_eq!(
            read_text(t.path(), Path::new("posts/max.md"))
                .unwrap()
                .len(),
            2 * 1024 * 1024
        );
        assert_eq!(
            read_text(t.path(), Path::new("posts/bad.md")).unwrap_err(),
            "posts/bad.md isn't UTF-8"
        );
        assert_eq!(read_text(t.path(), Path::new("posts/ok.md")).unwrap(), "hi");
    }

    #[test]
    fn other_files_in_a_document_folder_are_listed_apart() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), "posts/a.md", b"a");
        put(t.path(), "posts/img/boat.png", b"png");
        put(t.path(), "media/c.png", b"png");
        let w = walk(t.path(), &[], &|c| c == "media").unwrap();
        assert_eq!(w.others, [PathBuf::from("posts/img/boat.png")]);
        assert!(w.entries.contains(&doc("posts", "posts/a.md")));
        assert!(
            !w.entries
                .iter()
                .any(|e| matches!(e, Entry::Document { path, .. } if path.ends_with("boat.png")))
        );
    }

    #[test]
    fn only_limits_the_collections() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), "posts/a.md", b"a");
        put(t.path(), "pages/b.md", b"b");
        put(t.path(), "readme.md", b"r");
        let w = walk(t.path(), &["posts".into()], &none).unwrap();
        assert_eq!(w.entries, [doc("posts", "posts/a.md")]);
    }

    #[test]
    fn deep_nesting_stops_with_a_line() {
        let t = tempfile::tempdir().unwrap();
        let deep = format!("posts/{}", "d/".repeat(MAX_DEPTH));
        put(t.path(), &format!("{deep}a.md"), b"a");
        let w = run(t.path());
        assert!(
            matches!(&w.entries[..], [Entry::Skipped { why, .. }] if why.contains("deep")),
            "{:?}",
            w.entries
        );
    }

    #[test]
    fn an_unreadable_folder_is_fatal() {
        assert!(walk(Path::new("/nonexistent-tachyon-walk"), &[], &none).is_err());
    }

    fn mkfifo(path: &Path) {
        let ok = std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .unwrap();
        assert!(ok.success());
    }

    #[test]
    fn a_fifo_is_not_a_file_or_a_folder() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), "posts/a.md", b"a");
        mkfifo(&t.path().join("posts/pipe.md"));
        let w = run(t.path());
        assert_eq!(
            w.entries,
            [
                doc("posts", "posts/a.md"),
                skipped("posts/pipe.md", "not a file or a folder")
            ]
        );
        assert_eq!(
            read_text(t.path(), Path::new("posts/pipe.md")).unwrap_err(),
            "posts/pipe.md isn't a file"
        );
    }

    #[test]
    fn opening_a_fifo_does_not_block() {
        // What a FIFO swapped in after the check meets: the open returns at once, and
        // open_inside's identity check then refuses it.
        let t = tempfile::tempdir().unwrap();
        let pipe = t.path().join("pipe");
        mkfifo(&pipe);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(open_nonblocking(&pipe).map(|_| ())).unwrap());
        let opened = rx.recv_timeout(std::time::Duration::from_secs(5));
        assert!(matches!(opened, Ok(Ok(()))), "{opened:?}");
    }

    #[test]
    fn an_unreadable_subfolder_is_fatal() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        put(t.path(), "posts/locked/a.md", b"a");
        let locked = t.path().join("posts/locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let readable = fs::read_dir(&locked).is_ok(); // root reads it anyway
        let result = walk(t.path(), &[], &none);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        if readable {
            return;
        }
        let Err(Fatal(why)) = result else {
            panic!("{result:?}")
        };
        assert!(why.starts_with("can't read posts/locked:"), "{why}");
    }

    #[test]
    fn upload_folder_odd_pairs() {
        let t = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        put(outside.path(), "x.json", b"{}");
        put(t.path(), "media/card.png", b"png");
        put(t.path(), "media/card.png.json", b"{}");
        put(t.path(), "media/card.png.json.json", b"{}");
        put(t.path(), "media/lone.json", b"{}");
        put(t.path(), "media/pic.png", b"png");
        std::os::unix::fs::symlink(
            outside.path().join("x.json"),
            t.path().join("media/pic.png.json"),
        )
        .unwrap();
        let w = walk(t.path(), &[], &|c| c == "media").unwrap();
        assert_eq!(
            w.entries,
            [
                Entry::Upload {
                    collection: "media".into(),
                    file: "media/card.png".into(),
                    sidecar: Some("media/card.png.json".into())
                },
                skipped(
                    "media/card.png.json.json",
                    "a sidecar of a sidecar; only X.json beside X pairs"
                ),
                doc("media", "media/lone.json"),
                Entry::Upload {
                    collection: "media".into(),
                    file: "media/pic.png".into(),
                    sidecar: None
                },
                skipped(
                    "media/pic.png.json",
                    "a symlink; content push doesn't follow them"
                ),
            ]
        );
    }

    #[test]
    fn only_counts_hidden_names_in_its_collections() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), ".git/x", b"x");
        put(t.path(), "posts/_drafts/a.md", b"a");
        put(t.path(), "pages/_drafts/a.md", b"a");
        let w = walk(t.path(), &["posts".into()], &none).unwrap();
        assert_eq!(w.hidden, 1);
        assert_eq!(run(t.path()).hidden, 3);
    }

    #[test]
    fn the_depth_line_names_the_cap() {
        let t = tempfile::tempdir().unwrap();
        put(
            t.path(),
            &format!("posts/{}a.md", "d/".repeat(MAX_DEPTH)),
            b"a",
        );
        let w = run(t.path());
        let why = format!("more than {MAX_DEPTH} folders deep; content push stops there");
        assert!(matches!(&w.entries[..], [Entry::Skipped { why: w, .. }] if *w == why));
    }

    mod open {
        use super::*;
        use std::io::Read;

        const HIDDEN: &str =
            "is hidden from content push; images can't come from dot-files or folders";

        /// A repo root pushed as the folder, with a post in `posts/`.
        fn repo() -> tempfile::TempDir {
            let t = tempfile::tempdir().unwrap();
            put(t.path(), ".env", b"SECRET=1");
            put(t.path(), ".git/config", b"[core]");
            put(t.path(), "posts/a.md", b"![x](./img/a.png)");
            put(t.path(), "posts/img/a.png", b"png");
            t
        }

        fn open(dir: &Path, raw: &str) -> Result<(PathBuf, String), String> {
            let (path, mut file, meta) = open_local(dir, Path::new("posts"), raw, true)?;
            let mut body = String::new();
            file.read_to_string(&mut body).unwrap();
            // the metadata is the opened file's, so a size cap can trust it
            assert_eq!(meta.len(), body.len() as u64);
            Ok((path, body))
        }

        fn outside(dir: &Path, raw: &str) -> String {
            format!("{raw} is outside {}", dir.display())
        }

        #[test]
        fn dot_env_is_refused() {
            let t = repo();
            assert_eq!(
                open(t.path(), "../.env").unwrap_err(),
                format!("`.env` {HIDDEN}")
            );
        }

        #[test]
        fn git_config_is_refused() {
            let t = repo();
            assert_eq!(
                open(t.path(), "../.git/config").unwrap_err(),
                format!("`.git` {HIDDEN}")
            );
        }

        #[test]
        fn climbing_out_is_refused() {
            let t = repo();
            for raw in ["../../x.png", "img/../../../x.png", ".."] {
                let want = if raw == ".." {
                    // Lands on the folder itself, which isn't a file.
                    format!("{raw} isn't a file")
                } else {
                    outside(t.path(), raw)
                };
                assert_eq!(open(t.path(), raw).unwrap_err(), want);
            }
        }

        #[test]
        fn a_symlink_on_the_way_is_refused() {
            let t = repo();
            let away = tempfile::tempdir().unwrap();
            put(away.path(), "a.png", b"away");
            std::os::unix::fs::symlink(away.path(), t.path().join("posts/linked")).unwrap();
            std::os::unix::fs::symlink(away.path().join("a.png"), t.path().join("posts/b.png"))
                .unwrap();
            for raw in ["./linked/a.png", "b.png"] {
                assert_eq!(
                    open(t.path(), raw).unwrap_err(),
                    format!("{raw} is a symlink")
                );
            }
        }

        #[test]
        fn absolute_paths_are_refused() {
            let t = repo();
            let abs = t.path().join("posts/img/a.png");
            let abs = abs.to_str().unwrap();
            for raw in [abs, "/etc/passwd", "%2fetc/passwd"] {
                assert_eq!(open(t.path(), raw).unwrap_err(), outside(t.path(), raw));
            }
        }

        #[test]
        fn a_plain_image_opens() {
            let t = repo();
            for raw in ["./img/a.png", "img/a.png", "img/./../img/a.png"] {
                assert_eq!(
                    open(t.path(), raw).unwrap(),
                    (PathBuf::from("posts/img/a.png"), "png".into())
                );
            }
        }

        #[test]
        fn percent_encoding_is_decoded_once() {
            let t = repo();
            put(t.path(), "posts/my pic.png", b"pic");
            put(t.path(), "posts/%2e%2e/x.png", b"lit");
            assert_eq!(
                open(t.path(), "my%20pic.png").unwrap(),
                (PathBuf::from("posts/my pic.png"), "pic".into())
            );
            // Decoded once: `%252e` is the literal name `%2e`, not a second `..`.
            assert_eq!(
                open(t.path(), "%252e%252e/x.png").unwrap(),
                (PathBuf::from("posts/%2e%2e/x.png"), "lit".into())
            );
            for raw in [
                "%2e%2e/%2e%2e/x.png",
                "%2E%2E%2F%2E%2E%2Fx.png",
                "img%2f..%2f..%2f..%2fx",
            ] {
                assert_eq!(open(t.path(), raw).unwrap_err(), outside(t.path(), raw));
            }
            for raw in ["..%2f.env", "%2e%2e/%2eenv", "%2e%2e%2f%2e%65nv"] {
                assert_eq!(open(t.path(), raw).unwrap_err(), format!("`.env` {HIDDEN}"));
            }
        }

        #[test]
        fn backslashes_are_part_of_a_name() {
            let t = repo();
            put(t.path(), "posts/img\\..\\..\\x.png", b"lit");
            assert_eq!(
                open(t.path(), "img\\..\\..\\x.png").unwrap(),
                (PathBuf::from("posts/img\\..\\..\\x.png"), "lit".into())
            );
            // One name that starts with a dot, not two climbs.
            assert_eq!(
                open(t.path(), "..\\..\\x").unwrap_err(),
                format!("`..\\..\\x` {HIDDEN}")
            );
        }

        #[test]
        fn hidden_names_below_the_top_are_refused() {
            let t = repo();
            put(t.path(), "posts/_drafts/a.png", b"d");
            put(t.path(), "posts/node_modules/a.png", b"n");
            put(t.path(), "node_modules/a.png", b"top");
            assert_eq!(
                open(t.path(), "_drafts/a.png").unwrap_err(),
                format!("`_drafts` {HIDDEN}")
            );
            assert_eq!(
                open(t.path(), "node_modules/a.png").unwrap_err(),
                format!("`node_modules` {HIDDEN}")
            );
            assert_eq!(
                open(t.path(), "Node_Modules/a.png").unwrap_err(),
                format!("`Node_Modules` {HIDDEN}")
            );
            // `ſ` (U+017F) folds to `s` on APFS, so this is `node_modules` there.
            assert_eq!(
                open(t.path(), "node_module%C5%BF/a.png").unwrap_err(),
                format!("`node_moduleſ` {HIDDEN}")
            );
            // The walk's rule: `node_modules` at the top is a collection's folder.
            assert_eq!(
                open(t.path(), "../node_modules/a.png").unwrap().0,
                PathBuf::from("node_modules/a.png")
            );
        }

        #[test]
        fn non_paths_and_non_files_fail_cleanly() {
            let t = repo();
            assert_eq!(
                open(t.path(), "").unwrap_err(),
                "an image path can't be empty"
            );
            for raw in [
                "https://example.com/a.png",
                "//example.com/a.png",
                "media:abc",
                "media:media/abc",
            ] {
                assert_eq!(
                    open(t.path(), raw).unwrap_err(),
                    format!("{raw} isn't a local path")
                );
            }
            for raw in [".", "./", "img", "../posts"] {
                assert_eq!(
                    open(t.path(), raw).unwrap_err(),
                    format!("{raw} isn't a file")
                );
            }
            mkfifo(&t.path().join("posts/pipe.png"));
            assert_eq!(
                open(t.path(), "pipe.png").unwrap_err(),
                "pipe.png isn't a file"
            );
            // a NUL or a byte that isn't UTF-8, from percent-encoding
            for raw in ["a%00.png", "img/%00/a.png"] {
                assert_eq!(
                    open(t.path(), raw).unwrap_err(),
                    format!("{raw}: file name contained an unexpected NUL byte")
                );
            }
            for raw in ["%ff.png", "img%2f%ff"] {
                assert_eq!(
                    open(t.path(), raw).unwrap_err(),
                    format!("{raw} doesn't exist")
                );
            }
            for raw in ["nope.png", "img/a.png/x.png", "nope/x.png"] {
                assert_eq!(
                    open(t.path(), raw).unwrap_err(),
                    format!("{raw} doesn't exist")
                );
            }
        }
    }
}
