//! The names pull writes. Every segment is derived from what a server sends, never copied:
//! nothing may climb out of the folder, make a dot-file or a device name, or land two
//! documents on one file on a case-insensitive or normalising filesystem (spec D10, D14).

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use tachyon_core::schema::is_identifier;
use tachyon_core::validate::is_slug;
use unicode_normalization::{UnicodeNormalization, is_nfc};
use uuid::Uuid;

use super::files::hidden;

/// A Windows device name: the stem before any extension, trailing spaces dropped, in any
/// case. Windows opens the device for `con.txt` and `COM1 .md` alike (spec M15). `COM0` and
/// `LPT0` aren't devices everywhere, but refusing them costs only a name by id.
pub(crate) fn device_name(seg: &str) -> bool {
    let stem = seg
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    let stem = stem.to_ascii_uppercase();
    let numbered = ["COM", "LPT"].iter().any(|p| {
        stem.strip_prefix(p).is_some_and(|d| {
            let mut d = d.chars();
            matches!(
                (d.next(), d.next()),
                (Some('0'..='9' | '¹' | '²' | '³'), None)
            )
        })
    });
    numbered || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str())
}

/// A name shaped like an id. Only a document's own id names a file `<id>.<ext>`, so a
/// fallback by id never meets a slug or filename that took it first.
fn id_shaped(seg: &str) -> bool {
    Uuid::try_parse(seg.split('.').next().unwrap_or_default()).is_ok()
}

/// A collection's folder: its slug, when it's a collection slug and not a device name.
/// Collection slugs are ASCII, so they are NFC already.
pub fn collection_dir(slug: &str) -> Option<&str> {
    (is_identifier(slug, false) && !device_name(slug)).then_some(slug)
}

/// A document's file name: its slug when that's a slug, else its id. Slugs aren't
/// normalised on the server, and push reads a file's name as NFC, so a slug that isn't NFC
/// already would push back as a different slug: it's written by id.
pub fn doc_name(slug: Option<&str>, id: Uuid, ext: &str) -> String {
    match slug {
        Some(s) if is_slug(s) && is_nfc(s) && !device_name(s) && !id_shaped(s) => {
            format!("{s}.{ext}")
        }
        _ => format!("{id}.{ext}"),
    }
}

/// An upload's file name: its filename when that's safe, else its id and a clean extension.
/// A safe filename is ASCII, so it is NFC already.
pub fn upload_name(filename: &str, id: Uuid) -> String {
    let ok = (1..=200).contains(&filename.len())
        && filename.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        // Dot-, `_`- and `node_modules` names: push's walk would never see them again.
        && !hidden(OsStr::new(filename), true)
        && !filename.ends_with('.')
        && !device_name(filename)
        && !id_shaped(filename);
    if ok {
        filename.to_owned()
    } else {
        upload_by_id(filename, id)
    }
}

/// An upload's name by its id: `<id>.<ext>`, the extension cut to ASCII letters and digits.
pub fn upload_by_id(filename: &str, id: Uuid) -> String {
    let ext = filename.rsplit_once('.').map_or("", |(_, e)| e);
    let ext: String = ext
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(16)
        .collect();
    if ext.is_empty() {
        id.to_string()
    } else {
        format!("{id}.{}", ext.to_ascii_lowercase())
    }
}

/// A path as a case-insensitive, normalising filesystem sees it: `σ`/`ς`/`Σ`, `ß`/`ẞ`/`SS`
/// and NFC/NFD spellings all come out the same, and `fold(fold(x)) == fold(x)`.
pub fn fold(path: &str) -> String {
    let mut s: String = path.nfc().collect();
    // One round can leave more to fold (`ẞ` lowercases to `ß`, which uppercases to `SS`),
    // so repeat to a fixed point; a few rounds always reach it.
    for _ in 0..4 {
        let next: String = s.to_uppercase().to_lowercase().nfc().collect();
        if next == s {
            return s;
        }
        s = next;
    }
    debug_assert!(false, "fold of {path:?} found no fixed point in 4 rounds");
    s
}

/// The paths this run has written, each claimed by one document.
#[derive(Default)]
pub struct Claims {
    folded: HashSet<String>,
    /// Each path claimed, as spelt.
    exact: HashSet<PathBuf>,
    written: HashSet<(u64, u64)>,
}

impl Claims {
    /// Claims `rel` under `dir`; false when this run already took it, by its folded path or,
    /// for a filesystem that folds differently, by the file already there (spec m6).
    /// For any one path, `take`, the write and `wrote` must run in that order, one path at a
    /// time: the inode backstop only sees files already recorded.
    pub fn take(&mut self, dir: &Path, rel: &Path) -> bool {
        self.take_all(dir, &[rel])
    }

    /// [`Claims::take`] for every path of `rels` together: all of them, or none when any is
    /// taken, so nothing stays claimed and unwritten.
    pub fn take_all(&mut self, dir: &Path, rels: &[&Path]) -> bool {
        let keys: Vec<String> = rels.iter().map(|r| fold(&r.to_string_lossy())).collect();
        let free = keys.iter().zip(rels).all(|(key, rel)| {
            !self.folded.contains(key)
                && !fs::symlink_metadata(dir.join(rel)).is_ok_and(|m| self.has(&m))
        });
        let distinct = keys.iter().collect::<HashSet<_>>().len() == keys.len();
        if free && distinct {
            self.folded.extend(keys);
            self.exact.extend(rels.iter().map(|r| r.to_path_buf()));
        }
        free && distinct
    }

    /// Whether this run claimed `rel` as spelt, written or not: a case twin on a
    /// filesystem that keeps case is another file.
    pub fn taken(&self, rel: &Path) -> bool {
        self.exact.contains(rel)
    }

    /// Records a file this run wrote, by device and inode.
    pub fn wrote(&mut self, meta: &Metadata) {
        self.written.insert((meta.dev(), meta.ino()));
    }

    /// Whether this run wrote the file `meta` describes.
    pub fn has(&self, meta: &Metadata) -> bool {
        self.written.contains(&(meta.dev(), meta.ino()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: Uuid = Uuid::from_u128(0x0193_0000_0000_7000_8000_0000_0000_0001);

    #[test]
    fn taken_is_the_path_as_claimed_not_its_case_twin() {
        let dir = tempfile::tempdir().unwrap();
        let mut claims = Claims::default();
        assert!(claims.take(dir.path(), Path::new("media/card.png")));
        assert!(claims.taken(Path::new("media/card.png")));
        // A stale file of another case is another file where the filesystem says so.
        assert!(!claims.taken(Path::new("media/Card.png")));
    }

    #[test]
    fn device_names_any_case_and_extension_are_refused() {
        for name in [
            "con", "CON", "Con", "nul", "prn", "aux", "com1", "COM9", "lpt1", "lpt9",
        ] {
            assert_eq!(collection_dir(name), None, "{name}");
            let lower = name.to_ascii_lowercase();
            assert_eq!(
                doc_name(Some(&lower), ID, "md"),
                format!("{ID}.md"),
                "{name}"
            );
        }
        for (name, ext) in [
            ("con.txt", ".txt"),
            ("CON.png", ".png"),
            ("com1.txt", ".txt"),
            ("Lpt3.tar.gz", ".gz"),
            ("nul", ""),
            ("AUX.json", ".json"),
            ("con .png", ".png"),
            ("com¹.png", ".png"),
        ] {
            assert_eq!(upload_name(name, ID), format!("{ID}{ext}"), "{name}");
        }
        // `COM0` and `LPT0` too: not devices everywhere, but cheap to refuse.
        assert_eq!(collection_dir("com0"), None);
        assert_eq!(doc_name(Some("lpt0"), ID, "md"), format!("{ID}.md"));
        assert_eq!(upload_name("com0.png", ID), format!("{ID}.png"));
        // Not device names: a longer stem, or a number past the list.
        assert_eq!(collection_dir("console"), Some("console"));
        assert_eq!(collection_dir("com10"), Some("com10"));
        assert_eq!(doc_name(Some("con-tact"), ID, "md"), "con-tact.md");
        assert_eq!(upload_name("conf.png", ID), "conf.png");
    }

    #[test]
    fn sigma_forms_and_nfd_fold_together() {
        assert_eq!(fold("posts/σοφία.md"), fold("posts/ΣΟΦΊΑ.md"));
        assert_eq!(fold("posts/ς.md"), fold("posts/σ.md"));
        assert_eq!(fold("posts/Σ.md"), fold("posts/σ.md"));
        assert_eq!(fold("posts/caf\u{e9}.md"), fold("posts/cafe\u{301}.md"));
        assert_eq!(fold("posts/CAFE\u{301}.md"), fold("posts/caf\u{e9}.md"));
        assert_eq!(fold("posts/straße.md"), fold("posts/STRASSE.md"));
        assert_ne!(fold("posts/a.md"), fold("posts/b.md"));

        let dir = tempfile::tempdir().unwrap();
        let mut claims = Claims::default();
        assert!(claims.take(dir.path(), Path::new("posts/σ.md")));
        assert!(!claims.take(dir.path(), Path::new("posts/ς.md")));
        assert!(!claims.take(dir.path(), Path::new("posts/Σ.md")));
        assert!(claims.take(dir.path(), Path::new("posts/caf\u{e9}.md")));
        assert!(!claims.take(dir.path(), Path::new("posts/cafe\u{301}.md")));
    }

    #[test]
    fn non_nfc_slugs_are_written_by_id() {
        // Valid slugs the server keeps as sent, which push would read back NFC'd: `ά` with
        // oxia (NFC is U+03AC), conjoining jamo (NFC is `가`), a CJK compatibility ideograph.
        for slug in ["\u{1f71}", "\u{1100}\u{1161}", "\u{f900}"] {
            assert!(is_slug(slug) && !is_nfc(slug), "{slug:?}");
            assert_eq!(
                doc_name(Some(slug), ID, "md"),
                format!("{ID}.md"),
                "{slug:?}"
            );
        }
        assert_eq!(doc_name(Some("\u{3ac}"), ID, "md"), "\u{3ac}.md");
        assert_eq!(doc_name(Some("\u{ac00}"), ID, "md"), "\u{ac00}.md");
    }

    #[test]
    fn fold_is_idempotent() {
        assert_eq!(fold("ẞ"), fold("ss"));
        for x in [
            "ẞ",
            "Straße",
            "ΣΟΦΊΑΣ",
            "ǅ",
            "ﬃ",
            "İ",
            "\u{1f71}",
            "\u{1100}\u{1161}",
        ] {
            assert_eq!(fold(&fold(x)), fold(x), "{x:?}");
        }
    }

    #[test]
    fn fold_is_idempotent_for_every_char() {
        for c in char::MIN..=char::MAX {
            let once = fold(c.encode_utf8(&mut [0; 4]));
            assert_eq!(fold(&once), once, "{c:?}");
        }
    }

    #[test]
    fn card_png_and_card_png_upper_fold_together() {
        assert_eq!(fold("media/Card.png"), fold("media/card.png"));
        assert_eq!(fold("media/CARD.PNG"), fold("media/card.png"));
        let dir = tempfile::tempdir().unwrap();
        let mut claims = Claims::default();
        assert!(claims.take(dir.path(), Path::new("media/card.png")));
        assert!(!claims.take(dir.path(), Path::new("media/Card.png")));
        assert!(claims.take(dir.path(), Path::new("media/card.png.json")));
    }

    #[test]
    fn a_pair_is_claimed_whole_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let mut claims = Claims::default();
        assert!(claims.take(dir.path(), Path::new("media/x.json")));
        // `x.json` is taken, so `x` is left free too.
        let (x, side) = (Path::new("media/x"), Path::new("media/x.json"));
        assert!(!claims.take_all(dir.path(), &[x, side]));
        assert!(claims.take(dir.path(), Path::new("media/X")));
        assert!(claims.take_all(dir.path(), &[Path::new("a"), Path::new("a.json")]));
        assert!(!claims.take_all(dir.path(), &[Path::new("b"), Path::new("B")]));
    }

    #[test]
    fn a_file_this_run_wrote_is_taken_under_any_name() {
        // A filesystem whose fold differs from ours can show one file under two names our
        // fold keeps apart; a hard link stands in for that here.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.md"), "x").unwrap();
        std::fs::hard_link(dir.path().join("a.md"), dir.path().join("b.md")).unwrap();
        std::fs::write(dir.path().join("c.md"), "x").unwrap();
        let mut claims = Claims::default();
        assert!(claims.take(dir.path(), Path::new("a.md")));
        claims.wrote(&std::fs::metadata(dir.path().join("a.md")).unwrap());
        assert!(!claims.take(dir.path(), Path::new("b.md")));
        // A file already there that this run didn't write isn't a claim.
        assert!(claims.take(dir.path(), Path::new("c.md")));
    }

    #[test]
    fn slugs_and_identifiers_pass_through() {
        assert_eq!(collection_dir("posts"), Some("posts"));
        assert_eq!(collection_dir("node_modules"), Some("node_modules"));
        assert_eq!(collection_dir("Posts"), None);
        assert_eq!(collection_dir("../etc"), None);
        assert_eq!(collection_dir(""), None);
        assert_eq!(doc_name(Some("hello-world"), ID, "md"), "hello-world.md");
        assert_eq!(doc_name(Some("σοφία"), ID, "json"), "σοφία.json");
        assert_eq!(doc_name(None, ID, "json"), format!("{ID}.json"));
        let other = Uuid::from_u128(2).to_string();
        assert_eq!(doc_name(Some(&other), ID, "md"), format!("{ID}.md"));
        for bad in [
            "",
            "..",
            "a/b",
            "a\\b",
            ".env",
            "Hello",
            "a.b",
            "a\0b",
            "cafe\u{301}",
        ] {
            assert_eq!(doc_name(Some(bad), ID, "md"), format!("{ID}.md"), "{bad:?}");
        }
    }

    #[test]
    fn unsafe_upload_names_fall_back_to_the_id() {
        assert_eq!(upload_name("card.png", ID), "card.png");
        // Another document's id is never a name: it's that document's fallback.
        let other = Uuid::from_u128(2);
        assert_eq!(
            upload_name(&format!("{other}.png"), ID),
            format!("{ID}.png")
        );
        assert_eq!(
            upload_name(&format!("{other}.png.json"), ID),
            format!("{ID}.json")
        );
        assert_eq!(upload_name("Card-2_v1.PNG", ID), "Card-2_v1.PNG");
        assert_eq!(upload_name(".env", ID), format!("{ID}.env"));
        assert_eq!(upload_name("..", ID), ID.to_string());
        assert_eq!(upload_name("../../x.png", ID), format!("{ID}.png"));
        assert_eq!(upload_name("a.png.", ID), ID.to_string());
        assert_eq!(upload_name("a b.png", ID), format!("{ID}.png"));
        assert_eq!(upload_name("_draft.png", ID), format!("{ID}.png"));
        assert_eq!(upload_name("node_modules", ID), ID.to_string());
        assert_eq!(upload_name("café.JPG", ID), format!("{ID}.jpg"));
        assert_eq!(upload_name("x.p/n\\g", ID), format!("{ID}.png"));
        assert_eq!(upload_name(&"a".repeat(201), ID), ID.to_string());
        assert_eq!(
            upload_name(&format!("{}.png", "a".repeat(196)), ID),
            format!("{}.png", "a".repeat(196))
        );
        assert_eq!(
            upload_name(&format!("é.{}", "x".repeat(40)), ID),
            format!("{ID}.{}", "x".repeat(16))
        );
    }
}
