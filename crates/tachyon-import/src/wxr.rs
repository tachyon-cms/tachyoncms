//! A streaming reader for WordPress export files (WXR 1.0 to 1.2).
//!
//! The file is untrusted XML from another site, read one event at a time so memory stays
//! bounded whatever its size. Any `<!DOCTYPE` is refused, so no entity can be declared,
//! expanded or fetched; only the five entities XML predefines and numeric character
//! references are decoded. Nesting, attributes, names, one element's text and one item's
//! fields are capped, and a breach ends the read with an error naming its line. Control
//! characters XML forbids are dropped and counted rather than failing the file.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::io::{self, BufRead, Read};

use quick_xml::XmlVersion;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesRef, BytesStart, Event};

/// How deep elements may nest, `<rss>` counted.
pub const MAX_DEPTH: usize = 64;
/// The longest text one element may hold, once decoded.
pub const MAX_TEXT: usize = 16 << 20;
/// The most attributes one element may carry.
pub const MAX_ATTRIBUTES: usize = 64;
/// The longest element or attribute name, in bytes.
pub const MAX_NAME: usize = 256;
/// The most text one item keeps across all its fields.
pub const MAX_ITEM: usize = 64 << 20;
/// The most terms, and the most post meta pairs, one item keeps.
pub const MAX_LIST: usize = 10_000;
/// Room past `MAX_TEXT` for the markup around a text, such as `<![CDATA[` or a tag.
const SLACK: u64 = 64 << 10;
/// The most bytes one XML event may take from the file.
const MAX_EVENT: u64 = MAX_TEXT as u64 + SLACK;
const TOO_LONG: &str = "One piece of text or markup is longer than 16 MiB.";
const NOT_WXR: &str = "This isn't a WordPress export: it has no `<rss>` with a `<channel>`.";
const ITEM_TOO_BIG: &str = "One item holds more than 64 MiB of text.";
const NOT_UTF8: &str = "This file isn't UTF-8, and only UTF-8 exports can be read.";
/// The parser's buffer past this is let go after its event, not held for the whole file.
const KEEP_BUF: usize = 1 << 20;

/// The site the export came from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Site {
    pub title: String,
    pub base_site_url: String,
    pub base_blog_url: String,
    pub version: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Author {
    pub login: String,
    pub email: String,
    pub display_name: String,
}

/// A category, tag or custom taxonomy term.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Term {
    pub nicename: String,
    pub name: String,
    pub parent: Option<String>,
    pub description: String,
    pub taxonomy: String,
}

/// One `<item>`: a post, page, attachment, revision or any other post type, as written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Post {
    pub wp_id: u64,
    pub post_type: String,
    /// Decoded once to plain text, CDATA or not.
    pub title: String,
    /// Percent-decoded when that gives UTF-8, else as written.
    pub slug: String,
    pub status: String,
    pub post_date: String,
    pub post_date_gmt: String,
    pub author: String,
    pub parent: u64,
    pub menu_order: i64,
    pub password: Option<String>,
    /// `(domain, nicename)` for each `<category>` with a nicename.
    pub terms: Vec<(String, String)>,
    pub content: String,
    pub excerpt: String,
    pub guid: String,
    pub link: String,
    pub attachment_url: Option<String>,
    pub meta: Vec<(String, String)>,
    pub comments: u32,
    /// The line its `<item>` opens on.
    pub line: u64,
}

/// What the reader yields, in file order; the site first.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "each item is moved once, to its caller"
)]
pub enum Item {
    Site(Site),
    Author(Author),
    Category(Term),
    Tag(Term),
    Term(Term),
    Post(Post),
}

/// Why the file can't be read further, and the line it was found on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WxrError {
    pub line: u64,
    pub message: String,
}

impl std::fmt::Display for WxrError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for WxrError {}

/// The file, counting its lines and refusing to hand one event more than `MAX_EVENT`
/// bytes, so the parser's buffer never holds more than that.
struct Guard<R> {
    inner: R,
    lines: u64,
    used: u64,
}

impl<R: BufRead> Read for Guard<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = {
            let b = self.fill_buf()?;
            let n = b.len().min(out.len());
            out[..n].copy_from_slice(&b[..n]);
            n
        };
        self.consume(n);
        Ok(n)
    }
}

impl<R: BufRead> BufRead for Guard<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let left = MAX_EVENT.saturating_sub(self.used);
        if left == 0 {
            return Err(io::Error::other(TOO_LONG));
        }
        let b = self.inner.fill_buf()?;
        Ok(&b[..b.len().min(usize::try_from(left).unwrap_or(usize::MAX))])
    }

    fn consume(&mut self, n: usize) {
        // The bytes just handed out, still in the inner buffer until consumed.
        if let Ok(b) = self.inner.fill_buf() {
            self.lines += b[..n.min(b.len())].iter().filter(|&&c| c == b'\n').count() as u64;
        }
        self.used += n as u64;
        self.inner.consume(n);
    }
}

enum SiteState {
    Before,
    Open(Site),
    Yielded,
}

/// Reads a WXR file as a stream of `Item`s. After an error it yields nothing more.
pub struct Reader<R: BufRead> {
    xml: quick_xml::Reader<Guard<R>>,
    buf: Vec<u8>,
    /// The elements open now, outermost first.
    path: Vec<String>,
    /// The text of the innermost open element so far.
    text: String,
    site: SiteState,
    record: Option<Item>,
    /// Bytes the open item keeps, and whether it has its `wp:post_id`.
    kept: usize,
    has_id: bool,
    meta: (String, String),
    ready: VecDeque<Item>,
    dropped: u64,
    rooted: bool,
    done: bool,
}

impl<R: BufRead> Reader<R> {
    pub fn new(r: R) -> Self {
        Self {
            xml: quick_xml::Reader::from_reader(Guard {
                inner: r,
                lines: 0,
                used: 0,
            }),
            buf: Vec::new(),
            path: Vec::new(),
            text: String::new(),
            site: SiteState::Before,
            record: None,
            kept: 0,
            has_id: false,
            meta: Default::default(),
            ready: VecDeque::new(),
            dropped: 0,
            rooted: false,
            done: false,
        }
    }

    /// How many control characters XML forbids were dropped so far.
    pub fn dropped_controls(&self) -> u64 {
        self.dropped
    }

    fn line(&self) -> u64 {
        self.xml.get_ref().lines + 1
    }

    fn step(&mut self) -> Result<(), String> {
        let mut buf = std::mem::take(&mut self.buf);
        buf.clear();
        let r = self.event(&mut buf);
        if buf.capacity() > KEEP_BUF {
            buf = Vec::new();
        }
        self.buf = buf;
        r
    }

    fn event(&mut self, buf: &mut Vec<u8>) -> Result<(), String> {
        if self.xml.buffer_position() == 0 {
            let head = self
                .xml
                .get_mut()
                .inner
                .fill_buf()
                .map_err(|e| malformed(&e))?;
            if head.starts_with(&[0xff, 0xfe]) || head.starts_with(&[0xfe, 0xff]) {
                return Err(NOT_UTF8.into());
            }
        }
        self.xml.get_mut().used = 0;
        let event = self.xml.read_event_into(buf).map_err(|e| {
            match self.xml.get_ref().used >= MAX_EVENT {
                true => TOO_LONG.to_string(),
                false => malformed(&e),
            }
        })?;
        match event {
            Event::Start(e) => self.start(&e),
            Event::Empty(e) => {
                self.start(&e)?;
                self.end()
            }
            Event::End(_) => self.end(),
            Event::Text(t) => self.push_text(&t.xml10_content()),
            Event::CData(t) => self.push_text(&t.xml10_content()),
            Event::GeneralRef(r) => match r.resolve_char_ref() {
                Ok(Some(c)) => self.push_text(c.encode_utf8(&mut [0; 4])),
                Ok(None) => match resolve_predefined_entity(&r) {
                    Some(s) => self.push_text(s),
                    None => Err(format!("The entity `&{};` isn't one XML defines.", &*r)),
                },
                Err(_) => Err(format!("`&{};` isn't a character.", &*r)),
            },
            Event::DocType(_) => Err(
                "This file has a DOCTYPE, which a WordPress export never has, so it isn't read."
                    .into(),
            ),
            Event::Decl(d) => match d.encoding() {
                Some(Ok(enc)) if !matches!(&*enc.to_ascii_lowercase(), "utf-8" | "utf8") => {
                    Err(format!(
                        "This file says it's {}, and only UTF-8 exports can be read.",
                        head(&enc)
                    ))
                }
                Some(Err(e)) => Err(malformed(&e)),
                _ => Ok(()),
            },
            Event::PI(_) | Event::Comment(_) => Ok(()),
            Event::Eof => {
                if let Some(open) = self.path.last() {
                    return Err(format!("The file ends before `</{open}>`."));
                }
                if !matches!(self.site, SiteState::Yielded) {
                    return Err(NOT_WXR.into());
                }
                self.done = true;
                Ok(())
            }
        }
    }

    fn start(&mut self, e: &BytesStart) -> Result<(), String> {
        let name = e.name().as_ref().to_owned();
        if name.len() > MAX_NAME {
            return Err(format!("An element name is longer than {MAX_NAME} bytes."));
        }
        if self.path.len() >= MAX_DEPTH {
            return Err(format!("Elements nest more than {MAX_DEPTH} deep."));
        }
        let parent = self.path.last().map(String::as_str);
        let term = parent == Some("item") && name == "category";
        let (mut domain, mut nicename) = (None, None);
        for (n, a) in e.attributes().enumerate() {
            let a = a.map_err(|e| malformed(&e))?;
            if n >= MAX_ATTRIBUTES {
                return Err(format!(
                    "An element has more than {MAX_ATTRIBUTES} attributes."
                ));
            }
            let key = a.key.as_ref();
            if key.len() > MAX_NAME {
                return Err(format!(
                    "An attribute name is longer than {MAX_NAME} bytes."
                ));
            }
            if term && (key == "domain" || key == "nicename") {
                let value = a
                    .normalized_value(XmlVersion::Implicit1_0)
                    .map_err(|e| malformed(&e))?;
                let value = clean(value.trim(), &mut self.dropped).into_owned();
                match key {
                    "domain" => domain = Some(value),
                    _ => nicename = Some(value),
                }
            }
        }
        // `channel` and `item` only where WordPress writes them, so a record can't be
        // ended early or replaced by one nested inside it.
        let depth = self.path.len();
        match name.as_str() {
            "channel" if depth != 1 || parent != Some("rss") => {
                return Err(
                    "A `<channel>` is inside another element; it belongs directly in `<rss>`."
                        .into(),
                );
            }
            "item" if depth != 2 || parent != Some("channel") => {
                return Err(
                    "An `<item>` is inside another element; it belongs directly in `<channel>`."
                        .into(),
                );
            }
            _ => {}
        }
        // Prefixes such as `wp:` and `content:` are matched as written: WordPress always
        // writes these, and the sniff has checked the namespace they stand for.
        match (parent, name.as_str()) {
            (None, "rss") if !self.rooted => self.rooted = true,
            (None, _) => return Err(NOT_WXR.into()),
            (Some("rss"), "channel") => match self.site {
                SiteState::Before => self.site = SiteState::Open(Site::default()),
                _ => return Err("This file has more than one `<channel>`.".into()),
            },
            (Some("channel"), "wp:author" | "wp:category" | "wp:tag" | "wp:term" | "item") => {
                self.yield_site()?;
                let term = |taxonomy: &str| Term {
                    taxonomy: taxonomy.into(),
                    ..Term::default()
                };
                self.record = Some(match name.as_str() {
                    "wp:author" => Item::Author(Author::default()),
                    "wp:category" => Item::Category(term("category")),
                    "wp:tag" => Item::Tag(term("post_tag")),
                    "wp:term" => Item::Term(term("")),
                    _ => Item::Post(Post {
                        line: self.line(),
                        ..Post::default()
                    }),
                });
                (self.kept, self.has_id) = (0, false);
            }
            (Some("item"), "category") => {
                if let (Some(Item::Post(p)), Some(nicename)) = (&mut self.record, nicename)
                    && !nicename.is_empty()
                {
                    if p.terms.len() >= MAX_LIST {
                        return Err(format!("One item has more than {MAX_LIST} terms."));
                    }
                    let domain = domain.unwrap_or_else(|| "category".into());
                    self.kept += domain.len() + nicename.len();
                    if self.kept > MAX_ITEM {
                        return Err(ITEM_TOO_BIG.into());
                    }
                    p.terms.push((domain, nicename));
                }
            }
            (Some("item"), "wp:postmeta") => self.meta = Default::default(),
            _ => {}
        }
        self.path.push(name);
        self.text.clear();
        Ok(())
    }

    fn end(&mut self) -> Result<(), String> {
        let name = self.path.pop().unwrap_or_default();
        let text = std::mem::take(&mut self.text);
        let parent = self.path.last().map(String::as_str).unwrap_or_default();
        let grand = match self.path.len() {
            n @ 2.. => self.path[n - 2].as_str(),
            _ => "",
        };
        let depth = self.path.len();
        if depth == 1 && name == "channel" {
            return self.yield_site();
        }
        if depth == 2 && self.record.is_some() {
            let Some(record) = self.record.take() else {
                return Ok(());
            };
            if matches!(record, Item::Post(_)) && !self.has_id {
                return Err("An item has no `wp:post_id`.".into());
            }
            self.ready.push_back(record);
            return Ok(());
        }
        let kept = &mut self.kept;
        let mut keep = |s: String| -> Result<String, String> {
            *kept += s.len();
            match *kept > MAX_ITEM {
                true => Err(ITEM_TOO_BIG.into()),
                false => Ok(s),
            }
        };
        let trimmed = || text.trim().to_owned();
        match (&mut self.record, parent) {
            (None, "channel") if depth == 2 => {
                let SiteState::Open(site) = &mut self.site else {
                    return Ok(());
                };
                match name.as_str() {
                    "title" => site.title = clean(&decode_once(&text), &mut self.dropped).into(),
                    "wp:wxr_version" => {
                        let v = text.trim();
                        if !matches!(v, "1.0" | "1.1" | "1.2") {
                            return Err(format!(
                                "This is WXR version {v}; only 1.0 to 1.2 can be read."
                            ));
                        }
                        site.version = v.into();
                    }
                    "wp:base_site_url" => site.base_site_url = text,
                    "wp:base_blog_url" => site.base_blog_url = text,
                    _ => {}
                }
            }
            (Some(Item::Author(a)), "wp:author") => match name.as_str() {
                "wp:author_login" => a.login = trimmed(),
                "wp:author_email" => a.email = trimmed(),
                "wp:author_display_name" => {
                    a.display_name = clean(&decode_once(&text), &mut self.dropped).into()
                }
                _ => {}
            },
            (Some(Item::Category(t) | Item::Tag(t) | Item::Term(t)), _) => {
                let field = match (parent, name.as_str()) {
                    ("wp:category", "wp:category_nicename")
                    | ("wp:tag", "wp:tag_slug")
                    | ("wp:term", "wp:term_slug") => {
                        t.nicename = trimmed();
                        return Ok(());
                    }
                    ("wp:category", "wp:cat_name")
                    | ("wp:tag", "wp:tag_name")
                    | ("wp:term", "wp:term_name") => {
                        t.name = clean(&decode_once(&text), &mut self.dropped).into();
                        return Ok(());
                    }
                    ("wp:category", "wp:category_description")
                    | ("wp:tag", "wp:tag_description")
                    | ("wp:term", "wp:term_description") => &mut t.description,
                    ("wp:term", "wp:term_taxonomy") => &mut t.taxonomy,
                    ("wp:category", "wp:category_parent") | ("wp:term", "wp:term_parent") => {
                        t.parent = Some(trimmed()).filter(|p| !p.is_empty());
                        return Ok(());
                    }
                    _ => return Ok(()),
                };
                *field = text;
            }
            (Some(Item::Post(p)), "item") => match name.as_str() {
                "title" => p.title = keep(clean(&decode_once(&text), &mut self.dropped).into())?,
                "link" => p.link = keep(trimmed())?,
                "guid" => p.guid = keep(trimmed())?,
                "dc:creator" => p.author = keep(trimmed())?,
                "content:encoded" => p.content = keep(text)?,
                "excerpt:encoded" => p.excerpt = keep(text)?,
                "wp:post_id" => {
                    p.wp_id = number(&text, "wp:post_id")?;
                    self.has_id = true;
                }
                "wp:post_date" => p.post_date = keep(trimmed())?,
                "wp:post_date_gmt" => p.post_date_gmt = keep(trimmed())?,
                "wp:post_name" => {
                    let raw = text.trim();
                    let decoded = match percent_encoding::percent_decode_str(raw).decode_utf8() {
                        Ok(s) => s.into_owned(),
                        Err(_) => raw.to_owned(),
                    };
                    // A slug is one line of a URL: decoding can bring back control
                    // characters, and none of them (newline and tab included) belong in it.
                    let slug: String = decoded.chars().filter(|c| !c.is_control()).collect();
                    self.dropped += (decoded.chars().count() - slug.chars().count()) as u64;
                    p.slug = keep(slug)?
                }
                "wp:status" => p.status = keep(trimmed())?,
                "wp:post_parent" if !text.trim().is_empty() => {
                    p.parent = number(&text, "wp:post_parent")?
                }
                "wp:menu_order" if !text.trim().is_empty() => {
                    p.menu_order = number(&text, "wp:menu_order")?
                }
                "wp:post_type" => p.post_type = keep(trimmed())?,
                "wp:post_password" if !text.is_empty() => p.password = Some(keep(text)?),
                "wp:attachment_url" if !text.trim().is_empty() => {
                    p.attachment_url = Some(keep(trimmed())?)
                }
                "wp:postmeta" => {
                    if p.meta.len() >= MAX_LIST {
                        return Err(format!("One item has more than {MAX_LIST} post meta."));
                    }
                    p.meta.push(std::mem::take(&mut self.meta));
                }
                "wp:comment" => p.comments = p.comments.saturating_add(1),
                _ => {}
            },
            (Some(Item::Post(_)), "wp:postmeta") if grand == "item" => match name.as_str() {
                "wp:meta_key" => self.meta.0 = keep(text)?,
                "wp:meta_value" => self.meta.1 = keep(text)?,
                _ => {}
            },
            _ => {}
        }
        Ok(())
    }

    fn push_text(&mut self, s: &str) -> Result<(), String> {
        let s = clean(s, &mut self.dropped);
        if self.text.len() + s.len() > MAX_TEXT {
            return Err("One element's text is longer than 16 MiB.".into());
        }
        self.text.push_str(&s);
        Ok(())
    }

    /// Queues the site once its fields are in: before the first record, or at the
    /// channel's end.
    fn yield_site(&mut self) -> Result<(), String> {
        let SiteState::Open(site) = std::mem::replace(&mut self.site, SiteState::Yielded) else {
            return Ok(());
        };
        if site.version.is_empty() {
            return Err("This file has no `wp:wxr_version` before its first item.".into());
        }
        self.ready.push_back(Item::Site(site));
        Ok(())
    }
}

impl<R: BufRead> Iterator for Reader<R> {
    type Item = Result<Item, WxrError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(item) = self.ready.pop_front() {
                return Some(Ok(item));
            }
            if self.done {
                return None;
            }
            if let Err(message) = self.step() {
                self.done = true;
                return Some(Err(WxrError {
                    line: self.line(),
                    message,
                }));
            }
        }
    }
}

/// A parser error with its cause, which says what was wrong.
fn malformed(e: &dyn std::error::Error) -> String {
    match e.source() {
        Some(cause) => format!("This isn't well-formed XML: {e}: {cause}."),
        None => format!("This isn't well-formed XML: {e}."),
    }
}

fn number<T: std::str::FromStr>(text: &str, what: &str) -> Result<T, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("`{what}` isn't a number: `{}`.", head(text)))
}

/// The start of `s`, for an error message.
fn head(s: &str) -> &str {
    s.char_indices().nth(40).map_or(s, |(at, _)| &s[..at])
}

/// `s` without the control characters XML forbids, counting each one dropped.
fn clean<'a>(s: &'a str, dropped: &mut u64) -> Cow<'a, str> {
    let bad = |c: char| matches!(c, '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}');
    if !s.contains(bad) {
        return Cow::Borrowed(s);
    }
    Cow::Owned(
        s.chars()
            .filter(|&c| {
                *dropped += u64::from(bad(c));
                !bad(c)
            })
            .collect(),
    )
}

/// `s` with its five XML entities and numeric references decoded once; anything else
/// that starts with `&` is kept as written. WordPress writes a title HTML-escaped inside
/// the XML, so this is the title's own decoding, after the XML's.
fn decode_once(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        // Bounded, so a run of `&` with no `;` stays linear.
        let resolved = rest.as_bytes()[1..]
            .iter()
            .take(33)
            .position(|&b| b == b';')
            .and_then(|end| {
                let name = &rest[1..1 + end];
                let c: Cow<str> = match BytesRef::new(name).resolve_char_ref() {
                    Ok(Some(c)) => c.to_string().into(),
                    Ok(None) => resolve_predefined_entity(name)?.into(),
                    Err(_) => return None,
                };
                Some((c, end + 2))
            });
        match resolved {
            Some((c, len)) => {
                out.push_str(&c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_event_doesnt_keep_its_buffer() {
        let x = format!(
            "<?xml version=\"1.0\"?><rss><channel><wp:wxr_version>1.2</wp:wxr_version>\
             <item><wp:post_id>1</wp:post_id><content:encoded><![CDATA[{}]]></content:encoded>\
             </item><item><wp:post_id>2</wp:post_id></item></channel></rss>",
            "a".repeat(8 << 20)
        );
        let mut r = Reader::new(x.as_bytes());
        while !matches!(r.next(), Some(Ok(Item::Post(p))) if p.wp_id == 2) {}
        assert!(r.buf.capacity() <= 1 << 20, "{}", r.buf.capacity());
    }
}
