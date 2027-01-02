//! The WXR reader against the hand-written fixture and small hostile files.

use std::collections::BTreeMap;

use tachyon_import::wxr::{Item, Post, Reader, WxrError};

const XML: &str = include_str!("fixtures/small.xml");
const README: &str = include_str!("fixtures/README.md");

/// Everything `xml` reads to, the error that ended it if any, and the dropped count.
fn read(xml: &[u8]) -> (Vec<Item>, Option<WxrError>, u64) {
    let mut reader = Reader::new(xml);
    let mut items = Vec::new();
    let mut failed = None;
    for next in reader.by_ref() {
        match next {
            Ok(item) => items.push(item),
            Err(e) => {
                assert!(failed.is_none(), "nothing comes after an error");
                failed = Some(e);
            }
        }
    }
    (items, failed, reader.dropped_controls())
}

fn posts(items: &[Item]) -> Vec<&Post> {
    items
        .iter()
        .filter_map(|i| match i {
            Item::Post(p) => Some(p),
            _ => None,
        })
        .collect()
}

fn post(items: &[Item], title: &str) -> Post {
    posts(items)
        .into_iter()
        .find(|p| p.title == title)
        .unwrap_or_else(|| panic!("no post titled {title}"))
        .clone()
}

/// A minimal export around `items`, as WordPress writes its head.
fn wxr(version: &str, items: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" ?>
<rss version="2.0" xmlns:content="http://purl.org/rss/1.0/modules/content/" xmlns:wp="http://wordpress.org/export/{version}/">
<channel>
<title>Site</title>
<wp:wxr_version>{version}</wp:wxr_version>
<wp:base_site_url>http://example.com</wp:base_site_url>
<wp:base_blog_url>http://example.com</wp:base_blog_url>
{items}
</channel>
</rss>
"#
    )
}

fn item(inner: &str) -> String {
    format!("<item><wp:post_id>1</wp:post_id><wp:post_type>post</wp:post_type>{inner}</item>")
}

fn fails(xml: &str) -> WxrError {
    let (_, failed, _) = read(xml.as_bytes());
    failed.unwrap_or_else(|| panic!("no error for {}", &xml[..xml.len().min(300)]))
}

#[test]
fn the_fixture_reads_to_its_readme_counts() {
    let (items, failed, _) = read(XML.as_bytes());
    assert_eq!(failed, None);
    let Some(Item::Site(site)) = items.first() else {
        panic!("the site comes first");
    };
    assert_eq!(site.title, "Harbour Notes");
    assert_eq!(site.base_site_url, "https://example.com");
    assert_eq!(site.base_blog_url, "https://example.com");
    assert_eq!(site.version, "1.2");

    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut count = |k: &str, n: usize| *seen.entry(k.into()).or_default() += n;
    for i in &items {
        match i {
            Item::Site(_) => count("site", 1),
            Item::Author(_) => count("wp:author", 1),
            Item::Category(_) => count("wp:category", 1),
            Item::Tag(_) => count("wp:tag", 1),
            Item::Term(_) => count("wp:term", 1),
            Item::Post(p) => {
                count(&p.post_type, 1);
                count("wp:comment", p.comments as usize);
            }
        }
    }
    assert_eq!(seen.remove("site"), Some(1));
    let readme: BTreeMap<String, usize> = README
        .lines()
        .filter_map(|l| {
            let mut cells = l.trim().strip_prefix('|')?.split('|').map(str::trim);
            let (key, n) = (cells.next()?, cells.next()?.parse().ok()?);
            Some((key.to_string(), n))
        })
        .collect();
    assert_eq!(seen, readme);

    let Some(Item::Author(ana)) = items.get(1) else {
        panic!("authors follow the site");
    };
    assert_eq!(
        (
            ana.login.as_str(),
            ana.email.as_str(),
            ana.display_name.as_str()
        ),
        ("ana", "ana@example.com", "Ana Test")
    );
    let local = items
        .iter()
        .find_map(|i| match i {
            Item::Category(t) if t.nicename == "local" => Some(t.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        (
            local.name.as_str(),
            local.parent.as_deref(),
            local.taxonomy.as_str()
        ),
        ("Local", Some("news"), "category")
    );
    let fiction = items
        .iter()
        .find_map(|i| match i {
            Item::Term(t) => Some(t.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        (
            fiction.nicename.as_str(),
            fiction.taxonomy.as_str(),
            fiction.parent
        ),
        ("fiction", "genre", None)
    );

    // The first item is the child page, on the line its `<item>` opens.
    let team = post(&items, "Team");
    assert_eq!((team.wp_id, team.parent, team.menu_order), (20, 21, 1));
    assert_eq!(team.line, 75);
    assert_eq!(team.password, None);
    assert_eq!(team.attachment_url, None);

    let classic = posts(&items)
        .into_iter()
        .find(|p| p.wp_id == 10)
        .unwrap()
        .clone();
    assert_eq!(classic.post_type, "post");
    assert_eq!(classic.status, "publish");
    assert_eq!(classic.author, "ana");
    assert_eq!(classic.slug, "morning-at-the-lighthouse");
    assert_eq!(classic.guid, "https://example.com/?p=10");
    assert_eq!(classic.comments, 2);
    assert_eq!(
        classic.terms,
        [
            ("category", "news"),
            ("category", "local"),
            ("post_tag", "rust"),
            ("genre", "fiction"),
        ]
        .map(|(d, n)| (d.to_string(), n.to_string()))
    );
    let keys: Vec<&str> = classic.meta.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, ["_thumbnail_id", "_edit_lock", "custom_key"]);
    assert!(classic.content.contains("[caption"), "{}", classic.content);

    // A site that moved: the CDN host is read as written, for the allow list later.
    let market = post(&items, "Market stall");
    assert_eq!(
        market.attachment_url.as_deref(),
        Some("https://i0.wp.com/example.com/wp-content/uploads/2027/01/market.jpg")
    );
    let members = post(&items, "Members' corner");
    assert_eq!(members.password.as_deref(), Some("not-a-real-secret"));
    let product = post(&items, "Harbour mug");
    assert_eq!(product.guid, "https://example.com/?post_type=product&p=40");
    let pending = post(&items, "Tom &amp; Jerry\u{2019}s");
    assert_eq!(pending.post_date_gmt, "0000-00-00 00:00:00");
    let twice: Vec<u64> = posts(&items)
        .iter()
        .map(|p| p.wp_id)
        .filter(|id| *id == 10)
        .collect();
    assert_eq!(twice, [10, 10], "a repeated id is read, not merged");
}

#[test]
fn titles_decode_entities_once() {
    let (items, _, _) = read(XML.as_bytes());
    let pending = posts(&items)
        .into_iter()
        .find(|p| p.wp_id == 13)
        .unwrap()
        .clone();
    assert_eq!(pending.title, "Tom &amp; Jerry\u{2019}s");
    let cafe = posts(&items)
        .into_iter()
        .find(|p| p.wp_id == 18)
        .unwrap()
        .clone();
    assert_eq!(cafe.slug, "caf\u{e9}-\u{6e2f}");

    // The same title escaped instead of in CDATA decodes to the same text.
    let escaped = wxr(
        "1.2",
        &item("<title>Tom &amp;amp;amp; Jerry&amp;#8217;s</title>"),
    );
    let (items, failed, _) = read(escaped.as_bytes());
    assert_eq!(failed, None);
    assert_eq!(posts(&items)[0].title, "Tom &amp; Jerry\u{2019}s");
    for (title, want) in [
        ("<title>A &amp;amp; B</title>", "A & B"),
        ("<title><![CDATA[A &amp; B]]></title>", "A & B"),
        (
            "<title><![CDATA[A & B &hellip; &#x2014;]]></title>",
            "A & B &hellip; \u{2014}",
        ),
        (
            "<title><![CDATA[&#8217;&#0;&#x110000;]]></title>",
            "\u{2019}&#0;&#x110000;",
        ),
    ] {
        let (items, failed, _) = read(wxr("1.2", &item(title)).as_bytes());
        assert_eq!(failed, None, "{title}");
        assert_eq!(posts(&items)[0].title, want, "{title}");
    }
    for (slug, want) in [
        ("%e6%b8%af", "\u{6e2f}"),
        ("%E6%B8%AF", "\u{6e2f}"),
        ("plain", "plain"),
        // Not UTF-8 once decoded: kept as written.
        ("caf%e9", "caf%e9"),
    ] {
        let x = wxr(
            "1.2",
            &item(&format!("<wp:post_name>{slug}</wp:post_name>")),
        );
        let (items, failed, _) = read(x.as_bytes());
        assert_eq!(failed, None, "{slug}");
        assert_eq!(posts(&items)[0].slug, want, "{slug}");
    }
}

#[test]
fn a_doctype_is_refused_with_a_line() {
    let laughs = r#"<?xml version="1.0"?>
<!DOCTYPE rss [
 <!ENTITY lol "lol">
 <!ENTITY lol1 "&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;">
 <!ENTITY lol2 "&lol1;&lol1;&lol1;&lol1;&lol1;&lol1;&lol1;&lol1;&lol1;&lol1;">
]>
<rss xmlns:wp="http://wordpress.org/export/1.2/"><channel><title>&lol2;</title></channel></rss>"#;
    let xxe = r#"<?xml version="1.0"?>
<!DOCTYPE rss [<!ENTITY xxe SYSTEM "file:///etc/passwd">]>
<rss xmlns:wp="http://wordpress.org/export/1.2/"><channel><title>&xxe;</title></channel></rss>"#;
    for x in [laughs, xxe] {
        let (items, failed, _) = read(x.as_bytes());
        assert!(items.is_empty(), "nothing before the refusal");
        let e = failed.unwrap();
        assert!(e.line >= 2, "{e:?}");
        assert!(e.message.contains("DOCTYPE"), "{e:?}");
    }
    // Without a DOCTYPE, an entity XML doesn't define is an error, never text.
    let e = fails(&wxr("1.2", &item("<title>&xxe;</title>")));
    assert!(e.message.contains("xxe"), "{e:?}");
}

#[test]
fn a_truncated_file_is_an_error_with_a_line() {
    for at in [XML.len() - 3, XML.len() / 2, 2_000, 700] {
        let cut = &XML.as_bytes()[..at];
        let (items, failed, _) = read(cut);
        let e = failed.unwrap_or_else(|| panic!("no error cut at {at}"));
        let lines = cut.iter().filter(|b| **b == b'\n').count() as u64 + 1;
        assert!(e.line >= 1 && e.line <= lines, "{e:?} of {lines} lines");
        let whole = XML[..at].matches("</item>").count();
        assert_eq!(posts(&items).len(), whole, "no half item is yielded");
    }
    let e = fails("");
    assert_eq!(e.line, 1);
    let e = fails("<rss><channel>");
    assert!(e.message.contains("ends"), "{e:?}");
}

#[test]
fn malformed_xml_and_utf8_are_errors_with_a_line() {
    let body = wxr("1.2", &item("<title>a</title>"));
    let e = fails(&body.replace("<title>a</title>", "<title>a</titel>"));
    assert_eq!(e.line, 8, "{e:?}");
    assert!(e.message.contains("titel"), "{e:?}");
    let mut bad = body.into_bytes();
    let at = bad.windows(7).position(|w| w == b"<title>").unwrap();
    bad.splice(at + 7..at + 7, [0xff, 0xfe]);
    let (_, failed, _) = read(&bad);
    assert!(failed.is_some(), "invalid UTF-8 is refused");
    assert!(fails("<feed/>").message.contains("WordPress"));
    assert!(fails(&wxr("1.3", "")).message.contains("1.3"));
    for v in ["1.0", "1.1", "1.2"] {
        let (items, failed, _) = read(wxr(v, &item("")).as_bytes());
        assert_eq!(failed, None, "{v}");
        assert_eq!(items.len(), 2, "{v}");
    }
    assert!(
        fails(&wxr("1.2", "<item><wp:post_id>x</wp:post_id></item>"))
            .message
            .contains("post_id")
    );
}

#[test]
fn control_characters_are_dropped_and_counted() {
    let (items, _, dropped) = read(XML.as_bytes());
    assert_eq!(dropped, 1);
    let draft = post(&items, "Half-written notes");
    assert!(!draft.content.contains('\u{1}'));
    assert!(draft.content.contains("here: and"), "{}", draft.content);

    let x = wxr(
        "1.2",
        &item(
            "<title>a\u{1}b&#2;c</title><content:encoded><![CDATA[\u{b}\u{1f}x]]></content:encoded>",
        ),
    );
    let (items, failed, dropped) = read(x.as_bytes());
    assert_eq!(failed, None);
    assert_eq!(dropped, 4);
    assert_eq!(posts(&items)[0].title, "abc");
    assert_eq!(posts(&items)[0].content, "x");
}

#[test]
fn each_cap_is_fatal() {
    let nest = |n: usize| format!("{}{}", "<x>".repeat(n), "</x>".repeat(n));
    // rss and channel are two levels; an item a third.
    let (_, failed, _) = read(wxr("1.2", &nest(62)).as_bytes());
    assert_eq!(failed, None, "64 deep is fine");
    let e = fails(&wxr("1.2", &nest(63)));
    assert!(e.message.contains("64"), "{e:?}");

    let attrs = |n: usize| (0..n).map(|i| format!(" a{i}=\"1\"")).collect::<String>();
    let (_, failed, _) = read(wxr("1.2", &format!("<x{}/>", attrs(64))).as_bytes());
    assert_eq!(failed, None, "64 attributes are fine");
    let e = fails(&wxr("1.2", &format!("<x{}/>", attrs(65))));
    assert!(e.message.contains("attributes"), "{e:?}");

    let name = |n: usize| "n".repeat(n);
    let (_, failed, _) = read(wxr("1.2", &format!("<{0}></{0}>", name(256))).as_bytes());
    assert_eq!(failed, None, "a 256-byte name is fine");
    let e = fails(&wxr("1.2", &format!("<{0}></{0}>", name(257))));
    assert!(e.message.contains("256"), "{e:?}");
    let e = fails(&wxr("1.2", &format!("<x {}=\"1\"/>", name(257))));
    assert!(e.message.contains("256"), "{e:?}");

    const MIB: usize = 1 << 20;
    let text = |n: usize, cdata: bool| match cdata {
        true => item(&format!(
            "<content:encoded><![CDATA[{}]]></content:encoded>",
            "a".repeat(n)
        )),
        false => item(&format!(
            "<content:encoded>{}</content:encoded>",
            "aaaaaaa&amp;".repeat(n / 8 + 1)
        )),
    };
    let (items, failed, _) = read(wxr("1.2", &text(16 * MIB, true)).as_bytes());
    assert_eq!(failed, None, "16 MiB of text is fine");
    assert_eq!(posts(&items)[0].content.len(), 16 * MIB);
    for cdata in [true, false] {
        let e = fails(&wxr("1.2", &text(16 * MIB + 6, cdata)));
        assert!(e.message.contains("16 MiB"), "{e:?}");
    }
    let e = fails(&wxr("1.2", &format!("<!--{}-->", "a".repeat(17 * MIB))));
    assert!(e.message.contains("16 MiB"), "{e:?}");
}

#[test]
fn one_item_holds_at_most_its_caps() {
    const MIB: usize = 1 << 20;
    let meta = |n: usize, size: usize| {
        let value = "v".repeat(size);
        let one = format!(
            "<wp:postmeta><wp:meta_key>k</wp:meta_key><wp:meta_value>{value}</wp:meta_value></wp:postmeta>"
        );
        item(&one.repeat(n))
    };
    let (items, failed, _) = read(wxr("1.2", &meta(10_000, 1)).as_bytes());
    assert_eq!(failed, None);
    assert_eq!(posts(&items)[0].meta.len(), 10_000);
    let e = fails(&wxr("1.2", &meta(10_001, 1)));
    assert!(e.message.contains("10000"), "{e:?}");
    let e = fails(&wxr("1.2", &meta(5, 15 * MIB)));
    assert!(e.message.contains("64 MiB"), "{e:?}");
    let terms =
        |n: usize| item(&"<category domain=\"category\" nicename=\"a\">A</category>".repeat(n));
    let (items, failed, _) = read(wxr("1.2", &terms(10_000)).as_bytes());
    assert_eq!(failed, None);
    assert_eq!(posts(&items)[0].terms.len(), 10_000);
    assert!(fails(&wxr("1.2", &terms(10_001))).message.contains("10000"));
}

#[test]
fn nested_fields_stay_where_they_belong() {
    let x = wxr(
        "1.2",
        &item(
            "<title>Post</title><wp:comment><wp:comment_content>c</wp:comment_content>\
             <wp:commentmeta><wp:meta_key>akismet</wp:meta_key><wp:meta_value>1</wp:meta_value>\
             </wp:commentmeta></wp:comment><category>Legacy</category>",
        ),
    );
    let (items, failed, _) = read(x.as_bytes());
    assert_eq!(failed, None);
    let p = posts(&items)[0];
    assert_eq!(p.title, "Post");
    assert!(p.meta.is_empty(), "comment meta isn't post meta");
    assert!(
        p.terms.is_empty(),
        "a category without a nicename isn't a term"
    );
    assert_eq!(p.comments, 1);
}

#[test]
fn unknown_post_types_come_back_as_such() {
    let (items, _, _) = read(XML.as_bytes());
    let mug = post(&items, "Harbour mug");
    assert_eq!(mug.post_type, "product");
    assert_eq!(mug.wp_id, 40);
    assert_eq!(mug.meta[0].0, "_price");
}
