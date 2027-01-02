//! Seeded fuzz for the WXR reader (S7): the fixture mutated, and hostile files past each
//! cap. Every read must end, inside a bound, in items and at most one error, last, with
//! no kept text past its cap; never a panic.

use std::time::{Duration, Instant};

use crate::wxr::{Item, MAX_ITEM, MAX_TEXT, Reader};

const FIXTURE: &[u8] = include_bytes!("../tests/fixtures/small.xml");

/// The most time one hostile file may take in a debug build. An idle laptop takes under
/// 3s for the slowest.
const BOUND: Duration = Duration::from_secs(30);

/// xorshift64: the same cases on every run.
struct Rng(u64);

impl Rng {
    fn n(&mut self, m: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % m as u64) as usize
    }
}

/// Reads `bytes` through, checking what comes out; whether it ended in an error.
fn check(bytes: &[u8]) -> bool {
    let head = || String::from_utf8_lossy(&bytes[..bytes.len().min(200)]).into_owned();
    let mut reader = Reader::new(bytes);
    let mut failed = false;
    let mut yielded = 0usize;
    for next in reader.by_ref() {
        assert!(!failed, "nothing after an error: {}", head());
        yielded += 1;
        // Every item costs at least its tags, so a file can't yield more than its size.
        assert!(yielded <= bytes.len() + 1, "{}", head());
        match next {
            Err(e) => {
                assert!(e.line >= 1, "{e:?}");
                failed = true;
            }
            Ok(Item::Post(p)) => {
                let fields = [
                    &p.title,
                    &p.content,
                    &p.excerpt,
                    &p.slug,
                    &p.guid,
                    &p.link,
                    &p.author,
                    &p.status,
                    &p.post_type,
                    &p.post_date,
                    &p.post_date_gmt,
                ];
                assert!(fields.iter().all(|f| f.len() <= MAX_TEXT), "{}", head());
                let pairs = |l: &[(String, String)]| -> usize {
                    l.iter().map(|(k, v)| k.len() + v.len()).sum()
                };
                let kept: usize = fields.iter().map(|f| f.len()).sum::<usize>()
                    + pairs(&p.meta)
                    + pairs(&p.terms)
                    + p.password.as_ref().map_or(0, String::len)
                    + p.attachment_url.as_ref().map_or(0, String::len);
                assert!(kept <= MAX_ITEM, "{}", head());
                let control = |c: char| c < ' ' && !"\t\n\r".contains(c);
                for f in [&p.content, &p.title, &p.status, &p.post_type] {
                    assert!(!f.contains(control), "{}", head());
                }
                assert!(!p.slug.contains(char::is_control), "{}", head());
            }
            Ok(_) => {}
        }
    }
    assert!(reader.next().is_none(), "a finished reader stays finished");
    failed
}

#[test]
fn the_fixture_itself_reads_cleanly() {
    assert!(!check(FIXTURE));
}

/// The fixture, mutated: bytes flipped, cut short, markup inserted, pieces spliced in,
/// nesting bombs dropped in.
#[test]
fn random_mutations_never_panic_or_exceed_caps() {
    const INSERTS: &[&[u8]] = &[
        b"<",
        b">",
        b"&",
        b";",
        b"]]>",
        b"<![CDATA[",
        b"<!--",
        b"-->",
        b"<!DOCTYPE rss>",
        b"&#0;",
        b"&#x110000;",
        b"&#1;",
        b"&bogus;",
        b"\x01",
        b"\xff",
        b"\xc3",
        b"\xed\xa0\x80",
        b"</item>",
        b"<item>",
        b"</channel>",
        b"<wp:postmeta>",
        b"<category domain=\"x\" nicename=\"%ff\">",
        b"<wp:post_name>a%00b%0a</wp:post_name>",
        b"<channel>",
        b"<?pi x?>",
        b"\"",
        b"=",
    ];
    let mut rng = Rng(0x5eed_5758_5221);
    for _ in 0..10_000 {
        let mut bytes = FIXTURE.to_vec();
        for _ in 0..1 + rng.n(8) {
            let at = rng.n(bytes.len().max(1));
            match rng.n(5) {
                0 => bytes[at] ^= 1 << rng.n(8),
                1 => bytes.truncate(at),
                2 => {
                    let piece = INSERTS[rng.n(INSERTS.len())];
                    bytes.splice(at..at, piece.iter().copied());
                }
                3 => {
                    let from = rng.n(FIXTURE.len());
                    let piece = &FIXTURE[from..(from + rng.n(400)).min(FIXTURE.len())];
                    bytes.splice(at..at, piece.iter().copied());
                }
                _ => {
                    let bomb = b"<x>".repeat(1 + rng.n(200));
                    bytes.splice(at..at, bomb);
                }
            }
            if bytes.is_empty() {
                break;
            }
        }
        check(&bytes);
    }
}

/// The fixture cut short, every few bytes: each cut is an error with a line.
#[test]
fn every_truncation_is_an_error() {
    let end = FIXTURE.windows(6).rposition(|w| w == b"</rss>").unwrap() + 6;
    for at in (0..end).step_by(7) {
        assert!(check(&FIXTURE[..at]), "cut at {at} read as whole");
    }
    assert!(!check(&FIXTURE[..end]));
}

const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" ?>
<rss version="2.0" xmlns:content="http://purl.org/rss/1.0/modules/content/" xmlns:wp="http://wordpress.org/export/1.2/">
<channel><title>Site</title><wp:wxr_version>1.2</wp:wxr_version>
"#;

/// `body` in an export, unclosed when `open`.
fn wrap(body: &str, open: bool) -> Vec<u8> {
    let tail = if open { "" } else { "\n</channel></rss>\n" };
    format!("{HEAD}{body}{tail}").into_bytes()
}

fn item(inner: &str) -> String {
    format!("<item><wp:post_id>1</wp:post_id>{inner}</item>")
}

/// Files built to exhaust memory, the stack or the CPU: each ends inside `BOUND`, and
/// those past a cap in an error.
#[test]
fn hostile_files_stay_bounded() {
    let big = MAX_TEXT + 1024;
    let cases: Vec<(&str, Vec<u8>, bool)> = vec![
        ("deep nesting", wrap(&"<x>".repeat(1_000_000), true), true),
        (
            "deep nesting closed",
            wrap(
                &format!("{}{}", "<x>".repeat(100_000), "</x>".repeat(100_000)),
                false,
            ),
            true,
        ),
        (
            "billion laughs",
            format!(
                "<?xml version=\"1.0\"?><!DOCTYPE rss [<!ENTITY a \"{}\">{}]><rss>&z;</rss>",
                "x".repeat(10),
                (b'b'..=b'z')
                    .map(|c| format!(
                        "<!ENTITY {} \"{}\">",
                        c as char,
                        format!("&{};", (c - 1) as char).repeat(10)
                    ))
                    .collect::<String>()
            )
            .into_bytes(),
            true,
        ),
        (
            "external entity",
            b"<?xml version=\"1.0\"?><!DOCTYPE rss SYSTEM \"http://169.254.169.254/\"><rss/>"
                .to_vec(),
            true,
        ),
        (
            "a huge DOCTYPE",
            format!("<!DOCTYPE rss [{}", "<!-- x -->".repeat(big / 10)).into_bytes(),
            true,
        ),
        (
            "undeclared entities",
            wrap(&item(&"&xxe;".repeat(1000)), false),
            true,
        ),
        (
            "an entity flood",
            wrap(
                &item(&format!("<title>{}</title>", "&#x1F600;".repeat(big / 4))),
                false,
            ),
            true,
        ),
        (
            "a dangling ampersand flood",
            wrap(&item(&format!("<title>{}</title>", "&".repeat(big))), false),
            true,
        ),
        (
            "an ampersand flood just under the cap in CDATA",
            wrap(
                &item(&format!(
                    "<title><![CDATA[{}]]></title>",
                    "&".repeat(MAX_TEXT - 64)
                )),
                false,
            ),
            false,
        ),
        (
            "domains past the item cap",
            wrap(
                &item(
                    &format!(
                        "<category domain=\"{}\" nicename=\"x\"/>",
                        "d".repeat(1 << 20)
                    )
                    .repeat(70),
                ),
                false,
            ),
            true,
        ),
        (
            "huge CDATA",
            wrap(
                &item(&format!(
                    "<content:encoded><![CDATA[{}]]></content:encoded>",
                    "a".repeat(big)
                )),
                false,
            ),
            true,
        ),
        (
            "unclosed CDATA",
            wrap(&format!("<item><![CDATA[{}", "<p>".repeat(big / 3)), true),
            true,
        ),
        (
            "unclosed comment",
            wrap(&format!("<!--{}", "x".repeat(big)), true),
            true,
        ),
        (
            "a huge attribute",
            wrap(
                &format!("<x a=\"{}\"/>", "v".repeat(MAX_TEXT + (1 << 20))),
                false,
            ),
            true,
        ),
        (
            "a huge name",
            wrap(&format!("<{}/>", "n".repeat(big)), false),
            true,
        ),
        (
            "many attributes",
            wrap(
                &format!(
                    "<x {}/>",
                    (0..100_000)
                        .map(|i| format!("a{i}=\"1\" "))
                        .collect::<String>()
                ),
                false,
            ),
            true,
        ),
        (
            "many post meta",
            wrap(
                &item(&"<wp:postmeta><wp:meta_key>k</wp:meta_key></wp:postmeta>".repeat(20_000)),
                false,
            ),
            true,
        ),
        (
            "many terms",
            wrap(
                &item(&"<category domain=\"c\" nicename=\"n\"/>".repeat(20_000)),
                false,
            ),
            true,
        ),
        (
            "too much text in one item",
            wrap(
                &item(
                    &format!(
                        "<wp:postmeta><wp:meta_value>{}</wp:meta_value></wp:postmeta>",
                        "v".repeat(MAX_TEXT - 16)
                    )
                    .repeat(MAX_ITEM / MAX_TEXT + 1),
                ),
                false,
            ),
            true,
        ),
        (
            "many items",
            wrap(
                &"<item><wp:post_id>1</wp:post_id></item>".repeat(200_000),
                false,
            ),
            false,
        ),
        (
            "a control character flood",
            wrap(
                &item(&format!(
                    "<content:encoded><![CDATA[{}]]></content:encoded>",
                    "\u{1}".repeat(big)
                )),
                false,
            ),
            false,
        ),
        ("spaces", wrap(&" ".repeat(big), false), true),
        ("line ends", wrap(&"\n".repeat(big), false), true),
        (
            "malformed UTF-8",
            [wrap(&item("<title>"), true), vec![0xff; 1000]].concat(),
            true,
        ),
        ("only a root", b"<rss>".repeat(1000), true),
        ("nothing", Vec::new(), true),
    ];
    for (name, bytes, fails) in cases {
        let start = Instant::now();
        assert_eq!(check(&bytes), fails, "{name}");
        let took = start.elapsed();
        assert!(took < BOUND, "{name} took {took:?}");
    }
}
