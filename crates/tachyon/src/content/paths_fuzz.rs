//! Seeded fuzz for the names pull derives. Random server strings for collection slugs,
//! document slugs and upload filenames must never give a path outside the folder, a
//! dot-file or a device name, and no two documents in one run may take one folded path.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use super::paths::{Claims, collection_dir, doc_name, fold, upload_by_id, upload_name};

/// xorshift64: the same cases every run.
struct Rng(u64);

impl Rng {
    fn u(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn n(&mut self, m: usize) -> usize {
        (self.u() % m as u64) as usize
    }
}

/// Climbing, separators, NUL, device names, trailing dots and spaces, sigma forms, NFC and
/// NFD spellings, case pairs that fold, and plain slug pieces so some names pass.
const FRAGS: &[&str] = &[
    "..",
    ".",
    "/",
    "\\",
    "\0",
    "CON",
    "con",
    "com1.txt",
    "COM1",
    "lpt9",
    "nul",
    "aux.json",
    "prn",
    "com¹",
    " ",
    "σ",
    "ς",
    "Σ",
    "é",
    "e\u{301}",
    "E\u{301}",
    "ß",
    "SS",
    "ss",
    "ı",
    "I",
    "i",
    "İ",
    "K",
    "\u{212a}",
    "card",
    "Card",
    ".png",
    ".PNG",
    ".md",
    ".json",
    "-",
    "_",
    "a",
    "b",
    "hello",
    "world",
    "posts",
    "media",
    "node_modules",
    "~",
    ":",
    "*",
    "?",
    "\"",
    "<",
    "\u{202e}",
    "\u{feff}",
    "\u{200d}",
    "日本",
    "ǅ",
    "ẞ",
    "\u{1f71}",
    "\u{1100}\u{1161}",
    "\u{f900}",
    "ﬃ",
    "1",
    "9",
];

fn text(r: &mut Rng, ids: &[Uuid]) -> String {
    let mut s = String::new();
    match r.n(40) {
        0 => s.push_str(&"a".repeat(10_240)),
        1 => s.push_str(&"é".repeat(5_120)),
        2 => s.push_str(&ids[r.n(ids.len())].to_string()),
        3 => s.push_str(&format!("{}.png.json", ids[r.n(ids.len())])),
        _ => {}
    }
    for _ in 0..r.n(6) {
        if r.n(5) == 0 {
            let c = char::from_u32(r.u() as u32 % 0x11_0000).unwrap_or('x');
            s.push(c);
        } else {
            s.push_str(FRAGS[r.n(FRAGS.len())]);
        }
    }
    if r.n(3) == 0 { s.to_lowercase() } else { s }
}

/// Windows device names, written out rather than derived from `device_name`'s rule.
const DEVICES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM0", "COM1", "COM2", "COM3", "COM4",
    "COM5", "COM6", "COM7", "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT0", "LPT1", "LPT2", "LPT3",
    "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
];

/// The stem before any extension, trailing spaces dropped, in any case, is a device.
fn device(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or("").trim_end_matches(' ');
    DEVICES.iter().any(|d| d.eq_ignore_ascii_case(stem))
}

fn check(dir: &Path, rel: &Path) {
    let path = dir.join(rel);
    assert!(path.starts_with(dir), "{rel:?}");
    let segs: Vec<_> = rel.components().collect();
    assert_eq!(segs.len(), 2, "{rel:?}");
    for c in segs {
        let Component::Normal(seg) = c else {
            panic!("{rel:?}: {c:?}")
        };
        let seg = seg.to_str().expect("UTF-8");
        assert!(!seg.is_empty() && seg.len() <= 255, "{rel:?}");
        assert!(!seg.starts_with('.') && !seg.starts_with('_'), "{rel:?}");
        assert!(!seg.ends_with('.') && !seg.ends_with(' '), "{rel:?}");
        assert!(!seg.contains(['/', '\\', '\0']), "{rel:?}");
        assert!(!device(seg), "{rel:?}");
        // Push reads names as NFC: anything else would push back as another name.
        assert_eq!(seg, seg.nfc().collect::<String>(), "{rel:?}");
    }
}

#[test]
fn derived_paths_stay_inside_and_never_share_a_fold() {
    #[allow(clippy::unusual_byte_groupings)] // the seed as the plan spells it
    let mut r = Rng(0x9a7b_5eed_0f_f11e);
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    // Every id up front, so a name can take a later document's id before that document
    // falls back to it.
    let ids: Vec<Uuid> = (0..20_000)
        .map(|_| Uuid::from_u64_pair(r.u(), r.u()))
        .collect();
    let mut claims = Claims::default();
    // Folded path to the document holding it, kept apart from `Claims`.
    // A second key, built another way: NFD and a plain lowercase.
    let mut held: HashMap<String, Uuid> = HashMap::new();
    let mut held_nfd: HashMap<String, Uuid> = HashMap::new();
    let mut by_id = 0;
    for (case, &id) in ids.iter().enumerate() {
        let near = &ids[case.saturating_sub(50)..(case + 50).min(ids.len())];
        let coll = if r.n(3) == 0 {
            text(&mut r, near)
        } else {
            ["posts", "media", "con"][r.n(3)].into()
        };
        let Some(coll) = collection_dir(&coll) else {
            continue;
        };
        let upload = r.n(2) == 0;
        let ext = ["md", "json"][r.n(2)];
        let raw = text(&mut r, near);
        let mut names = if upload {
            let n = upload_name(&raw, id);
            vec![PathBuf::from(&n), PathBuf::from(format!("{n}.json"))]
        } else {
            let slug = (r.n(5) != 0).then_some(raw.as_str());
            vec![PathBuf::from(doc_name(slug, id, ext))]
        };
        let rels: Vec<_> = names.iter().map(|n| Path::new(coll).join(n)).collect();
        if !rels.iter().all(|rel| claims.take(dir, rel)) {
            // A second claimant is written by id, which nothing else can take.
            by_id += 1;
            names = if upload {
                let n = upload_by_id(&raw, id);
                vec![PathBuf::from(&n), PathBuf::from(format!("{n}.json"))]
            } else {
                vec![PathBuf::from(doc_name(None, id, ext))]
            };
        }
        for n in &names {
            let rel = Path::new(coll).join(n);
            if !rels.contains(&rel) {
                assert!(claims.take(dir, &rel), "case {case}: {rel:?}");
            }
            check(dir, &rel);
            let rel_str = rel.to_str().unwrap();
            let folded = fold(rel_str);
            assert_eq!(fold(&folded), folded, "case {case}: {rel:?}");
            let nfd: String = rel_str.nfd().collect::<String>().to_lowercase();
            for (map, key) in [(&mut held, folded), (&mut held_nfd, nfd)] {
                let prev = map.insert(key, id);
                assert!(
                    prev.is_none_or(|p| p == id),
                    "case {case}: {rel:?} folds onto {prev:?}'s path"
                );
            }
        }
    }
    assert!(
        by_id > 100,
        "too few collisions to test the fallback: {by_id}"
    );
}
