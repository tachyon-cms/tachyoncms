//! Block markup to rich text (S6): a post body as the WordPress block editor stores it,
//! HTML with its blocks marked by comments (`<!-- wp:paragraph -->…<!-- /wp:paragraph -->`),
//! read into a tree of blocks and then mapped, block by block, to the rich text a field
//! holds. Markup between blocks, and inside the blocks that are HTML at heart, goes
//! through S5's `from_html` in order; what has no node is kept as an `html` block with
//! its original markup, and every loss is counted by kind and block name.
//!
//! The parser makes one pass over the body. Each search it makes either finds the
//! delimiter the pass then steps over or is remembered as finding none, attribute JSON is
//! capped at `MAX_ATTRS_JSON` and read once, blocks nest at most `MAX_BLOCK_DEPTH` deep
//! (deeper ones are kept whole, as their markup), and a body of more than `MAX_BLOCKS`
//! blocks is kept whole. The tree is built on a heap stack, never by recursion. The tree
//! holds each block's attributes as parsed JSON for as long as it lives: up to about 20
//! times the body's size for a body of nothing but small attribute objects.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::LazyLock;

use serde_json::{Map, Value, json};

use super::html_in::{
    BlockMarkup, GALLERY_IDS, HtmlCtx, ImgRef, Losses, MAX_HTML, RawAs, allows, encode_quotes,
    from_block_html, from_html, gallery_holds, provider, raw_as, raw_node, web_url, whole,
};
use super::{Feature, LinkRef, MAX_NODES, lower_schemes, step, validate};
use crate::schema::{BlockDef, FieldKind};

/// The most attribute JSON one block's opening comment may carry.
pub const MAX_ATTRS_JSON: usize = 64 << 10;
/// How deep blocks may nest; one deeper is kept whole, as its markup.
pub const MAX_BLOCK_DEPTH: usize = 32;
/// How many blocks one body may hold; past that the body is kept whole.
pub const MAX_BLOCKS: usize = MAX_NODES;

/// One block: its name with a namespace (`core/paragraph` for `wp:paragraph`), its
/// attributes, and what it holds in order.
#[derive(Debug, Clone, PartialEq)]
pub struct WpBlock {
    pub name: String,
    pub attrs: Map<String, Value>,
    pub inner: Vec<Chunk>,
    /// Where the block sits in the body it was read from, its comments included; a block
    /// left open ends where its parent (or the body) does.
    pub span: Range<usize>,
    /// Kept as its markup, whatever its name: its attributes were past `MAX_ATTRS_JSON`
    /// or it nested past `MAX_BLOCK_DEPTH`. Its `attrs` and `inner` are empty.
    pub whole: bool,
}

/// A piece of a body: markup outside any block's comments, or a block.
#[derive(Debug, Clone, PartialEq)]
pub enum Chunk {
    Html(String),
    Block(WpBlock),
}

/// A block comment: `<!-- wp:name {attrs} -->`, `<!-- wp:name /-->` or `<!-- /wp:name -->`.
struct Delim<'s> {
    closer: bool,
    void: bool,
    name: String,
    attrs: Option<&'s str>,
    end: usize,
}

fn name_part(b: &[u8], i: usize) -> usize {
    if !b.get(i).is_some_and(u8::is_ascii_lowercase) {
        return 0;
    }
    1 + b[i + 1..]
        .iter()
        .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
        .count()
}

/// Where the next `-->` at or after `from` ends, remembering the last search: a later one
/// starting no further than what it found finds the same.
fn comment_end(src: &str, from: usize, memo: &mut Option<(usize, Option<usize>)>) -> Option<usize> {
    if let Some((at, found)) = *memo
        && at <= from
        && found.is_none_or(|f| from <= f - 3)
    {
        return found;
    }
    let found = src[from..].find("-->").map(|p| from + p + 3);
    *memo = Some((from, found));
    found
}

/// The block comment starting at `at`, where `src[at..]` starts with `<!--`, if it is one:
/// the shape WordPress's parser reads, attributes ending at the comment's first `-->`.
fn delimiter<'s>(
    src: &'s str,
    at: usize,
    memo: &mut Option<(usize, Option<usize>)>,
) -> Option<Delim<'s>> {
    let b = src.as_bytes();
    let ws = |c: &u8| c.is_ascii_whitespace();
    let mut i = at + 4;
    let lead = b[i..].iter().take_while(|c| ws(c)).count();
    if lead == 0 {
        return None;
    }
    i += lead;
    let closer = b.get(i) == Some(&b'/');
    i += usize::from(closer);
    if !src[i..].starts_with("wp:") {
        return None;
    }
    i += 3;
    let first = name_part(b, i);
    if first == 0 {
        return None;
    }
    let mut name = &src[i..i + first];
    i += first;
    let mut ns = None;
    if b.get(i) == Some(&b'/') {
        let second = name_part(b, i + 1);
        if second == 0 {
            return None;
        }
        ns = Some(name);
        name = &src[i + 1..i + 1 + second];
        i += 1 + second;
    }
    if !b.get(i).is_some_and(ws) {
        return None;
    }
    let end = comment_end(src, i, memo)?;
    // What follows the name: spaces, then attributes and more spaces, then `/` for a
    // block with no end comment, right before `-->`.
    let mut rest = &src[i..end - 3];
    let void = rest.ends_with('/');
    if void {
        rest = &rest[..rest.len() - 1];
    }
    let trim = |s: &'s str| s.trim_matches(|c: char| c.is_ascii_whitespace());
    let attrs = match trim(rest) {
        "" => None,
        a if a.starts_with('{') && a.ends_with('}') && rest.as_bytes().last().is_some_and(ws) => {
            Some(a)
        }
        _ => return None,
    };
    let name = format!("{}/{name}", ns.unwrap_or("core"));
    Some(Delim {
        closer,
        void,
        name,
        attrs,
        end,
    })
}

/// A block being read: what it holds so far.
struct Frame {
    name: String,
    attrs: Map<String, Value>,
    start: usize,
    inner: Vec<Chunk>,
    whole: bool,
    /// Inside a block kept whole: read only to find where that one ends.
    hidden: bool,
}

/// `content`, a post body, as the block tree WordPress's parser reads from it. A block
/// left open ends where its parent does (loss `unclosed-block`); a closing comment that
/// opened nothing is dropped (`unopened-block:<name>`); attribute JSON past the cap keeps
/// the block whole (`attributes-too-large:<name>`), and JSON that isn't an object is
/// dropped (`bad-attributes:<name>`); blocks past the depth limit are kept whole
/// (`too-deep`). Past `MAX_BLOCKS` the body is one `Chunk::Html` and the loss `too-large`.
pub fn parse_blocks(content: &str) -> (Vec<Chunk>, Losses) {
    let mut losses = Losses::default();
    let mut top: Vec<Chunk> = Vec::new();
    let mut stack: Vec<Frame> = Vec::new();
    // How many frames of each name are open, so a closer finds its opener in one look.
    let mut open: HashMap<String, usize> = HashMap::new();
    let mut memo = None;
    let mut blocks = 0usize;
    let mut pos = 0;
    let mut text_from = 0;

    fn place(top: &mut Vec<Chunk>, stack: &mut [Frame], chunk: Chunk) {
        match stack.last_mut() {
            Some(f) if f.hidden || f.whole => {}
            Some(f) => f.inner.push(chunk),
            None => top.push(chunk),
        }
    }
    fn text(top: &mut Vec<Chunk>, stack: &mut [Frame], s: &str) {
        if !s.is_empty() {
            let hidden = stack.last().is_some_and(|f| f.hidden || f.whole);
            if !hidden {
                place(top, stack, Chunk::Html(s.to_owned()));
            }
        }
    }
    let close = |f: Frame, end: usize, top: &mut Vec<Chunk>, stack: &mut Vec<Frame>| {
        if f.hidden {
            return;
        }
        let block = WpBlock {
            name: f.name,
            attrs: f.attrs,
            inner: f.inner,
            span: f.start..end,
            whole: f.whole,
        };
        place(top, stack, Chunk::Block(block));
    };

    while let Some(p) = content[pos..].find("<!--").map(|p| p + pos) {
        step();
        pos = p + 4;
        let Some(d) = delimiter(content, p, &mut memo) else {
            continue;
        };
        text(&mut top, &mut stack, &content[text_from..p]);
        pos = d.end;
        text_from = d.end;
        if d.closer {
            if open.get(&d.name).copied().unwrap_or(0) == 0 {
                losses.add(&format!("unopened-block:{}", d.name), 1);
                continue;
            }
            while let Some(f) = stack.pop() {
                step();
                if let Some(n) = open.get_mut(&f.name) {
                    *n -= 1;
                }
                let matched = f.name == d.name;
                if matched {
                    close(f, d.end, &mut top, &mut stack);
                    break;
                }
                if !f.hidden {
                    losses.add("unclosed-block", 1);
                }
                close(f, p, &mut top, &mut stack);
            }
            continue;
        }
        blocks += 1;
        if blocks > MAX_BLOCKS {
            losses = Losses::default();
            losses.add("too-large", 1);
            return (vec![Chunk::Html(content.to_owned())], losses);
        }
        let hidden = stack.last().is_some_and(|f| f.hidden || f.whole);
        let mut whole = !hidden && stack.len() >= MAX_BLOCK_DEPTH;
        if whole {
            losses.add("too-deep", 1);
        }
        let mut attrs = Map::new();
        if let Some(a) = d.attrs.filter(|_| !hidden && !whole) {
            if a.len() > MAX_ATTRS_JSON {
                losses.add(&format!("attributes-too-large:{}", d.name), 1);
                whole = true;
            } else {
                match serde_json::from_str::<Value>(a) {
                    Ok(Value::Object(m)) => attrs = m,
                    _ => losses.add(&format!("bad-attributes:{}", d.name), 1),
                }
            }
        }
        let frame = Frame {
            name: d.name,
            attrs,
            start: p,
            inner: Vec::new(),
            whole,
            hidden,
        };
        if d.void {
            close(frame, d.end, &mut top, &mut stack);
        } else {
            *open.entry(frame.name.clone()).or_default() += 1;
            stack.push(frame);
        }
    }
    text(&mut top, &mut stack, &content[text_from..]);
    while let Some(f) = stack.pop() {
        step();
        if !f.hidden {
            losses.add("unclosed-block", 1);
        }
        close(f, content.len(), &mut top, &mut stack);
    }
    (top, losses)
}

// ---------------------------------------------------------------------------------------
// Mapping

/// How many bytes of shared blocks one body may inline, all told.
const SHARED_BYTES: usize = MAX_HTML;
/// How deep shared blocks may hold one another.
const SHARED_DEPTH: usize = 8;

/// Blocks that are HTML at heart and nest inside one another's markup (a list's items,
/// a list in an item): read with their parent as one piece of markup. Any other block
/// inside them is mapped on its own, after them.
const HEART: &[&str] = &[
    "core/paragraph",
    "core/heading",
    "core/list",
    "core/list-item",
    "core/code",
    "core/preformatted",
    "core/table",
    "core/separator",
];

/// Every block name a body held, with how many there were and how many of those were
/// kept as markup rather than mapped: what the import's review sums up (S6).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockSummary {
    pub seen: BTreeMap<String, (u64, u64)>,
}

impl BlockSummary {
    fn saw(&mut self, name: &str) {
        match self.seen.get_mut(name) {
            Some(e) => e.0 += 1,
            None => {
                self.seen.insert(name.to_owned(), (1, 0));
            }
        }
    }

    fn kept(&mut self, name: &str) {
        if let Some(e) = self.seen.get_mut(name) {
            e.1 += 1;
        }
    }

    pub fn merge(&mut self, other: &BlockSummary) {
        for (name, (n, raw)) in &other.seen {
            let e = self.seen.entry(name.clone()).or_default();
            e.0 += n;
            e.1 += raw;
        }
    }
}

#[cfg(test)]
thread_local! {
    /// The markup of each block that gave no node and counted no loss, for the fuzz's
    /// check that nothing with text in it goes missing unsaid.
    pub(super) static SILENT: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// `content`, a block editor body, as a rich text value for `ctx.kind`, what didn't carry
/// over, and the blocks it held. `reusable` gives a shared block's (`wp_block` item's)
/// content by its ID; it's asked once per ID. Each row of S6's table maps as it says;
/// the loss kinds beyond S5's (`Losses`) name the block they came from, as
/// `<what>:<block>`:
///
/// - `alignment`, `colour`, `font`, `drop-cap`, `layout`, `vertical-alignment`,
///   `spacing`, `style` (an `is-style-*` variant), `class` (a custom class), `anchor`:
///   attributes with no place in rich text.
/// - `pullquote-style`, `whitespace` (a verse's spaces past its line breaks), `size` and
///   `image-link` (an image's), `columns` and `crop` (a gallery's), `aspect-ratio` (an
///   embed's), `background` and `overlay` (a cover's), `width` (a column's, unreadable),
///   `caption-format` (a caption's marks, kept as plain text), `content` (what a caption
///   or a button held beyond text, such as an image), `text-format` (a button's marks),
///   `extra-link` (a button's links past its first), `empty` (a button with nothing in
///   it).
/// - `block:<name>`: a block with no node, kept as its markup; `kept:<name>`: a block the
///   field has no node for (no `gallery` block, say, or no image brought in), kept as its
///   markup; `dropped:<name>`: `more`, `nextpage` and `spacer`, which rich text has no
///   use for; `unfit:<name>`: a block whose mapping the field wouldn't take (nested too
///   deep, a caption too long), kept as its markup. A block kept as its markup counts
///   only why, not what its mapping would have lost.
/// - `shared-block`: a shared block inlined, no longer shared; `shared-block-missing`,
///   `shared-block-loop` (one holding itself, or nested past `SHARED_DEPTH`) and
///   `too-large:core/block` (past `SHARED_BYTES`): kept as its comment.
/// - `internal-link`: a link to one of the site's pages the field (or a button's URL)
///   can't link to as a document, kept as its old URL.
/// - And the parser's (`parse_blocks`).
pub fn from_blocks(
    content: &str,
    ctx: &HtmlCtx,
    reusable: &dyn Fn(u64) -> Option<String>,
) -> (Value, Losses, BlockSummary) {
    #[cfg(test)]
    SILENT.with(|s| s.borrow_mut().clear());
    let kept_whole = |kind: &str| {
        let (doc, losses) = whole(content, ctx, kind);
        (doc, losses, BlockSummary::default())
    };
    if content.len() > MAX_HTML {
        return kept_whole("too-large");
    }
    let (chunks, losses) = parse_blocks(content);
    if losses.get("too-large") > 0 {
        return kept_whole("too-large");
    }
    let mut conv = Conv {
        reusable,
        losses,
        summary: BlockSummary::default(),
        shared_left: SHARED_BYTES,
        expanding: Vec::new(),
        shared: HashMap::new(),
        journal: Vec::new(),
    };
    let mut out = Vec::new();
    let mut nodes = 0;
    for chunk in &chunks {
        step();
        let before = out.len();
        match chunk {
            Chunk::Html(h) => conv.html(h, ctx, None, &mut out),
            Chunk::Block(b) => conv.block(content, b, ctx, 1, true, &mut out),
        }
        // Nothing this far out can be taken back.
        conv.journal.clear();
        nodes += out[before..].iter().map(count).sum::<usize>();
        if nodes > MAX_NODES {
            return kept_whole("too-large");
        }
    }
    let mut doc = json!({"type": "doc", "content": out});
    lower_schemes(&mut doc);
    if validate(&doc, ctx.kind, "body").is_err() {
        return kept_whole("invalid");
    }
    (doc, conv.losses, conv.summary)
}

/// Nodes in `v`, those inside block fields too, as the validator counts them.
fn count(v: &Value) -> usize {
    match v {
        Value::Object(o) => {
            usize::from(o.get("type").is_some_and(Value::is_string))
                + o.values().map(count).sum::<usize>()
        }
        Value::Array(a) => a.iter().map(count).sum(),
        _ => 0,
    }
}

fn is_raw(node: &Value) -> bool {
    node["type"] == "block" && node["attrs"]["blockType"] == "html"
}

/// A rich text kind with every feature but files and blocks, links to no collection:
/// what a caption or a button is read as before its text is taken.
static ANY: LazyLock<FieldKind> = LazyLock::new(|| FieldKind::RichText {
    features: None,
    relation_to: Vec::new(),
    blocks: Vec::new(),
    upload: None,
});

/// Losses S5 counts on the elements the block editor wraps a block's content in.
const NOISE: &[&str] = &["unwrapped:div", "unwrapped:figure", "unwrapped:figcaption"];

/// A shared block asked for: its content, or why it can't be inlined.
enum Shared {
    Body(Rc<str>),
    Missing,
    /// Past what the budget had left.
    Large,
}

/// What mapping a block came to.
enum Mapped {
    Done,
    /// Keep the block as its markup, counting this loss (none when it's been counted).
    Keep(Option<String>),
}

struct Conv<'r> {
    reusable: &'r dyn Fn(u64) -> Option<String>,
    losses: Losses,
    summary: BlockSummary,
    /// Bytes of shared blocks that may still be inlined.
    shared_left: usize,
    /// The shared blocks being inlined, outermost first.
    expanding: Vec<u64>,
    shared: HashMap<u64, Shared>,
    /// Every loss counted since the body's block being mapped began, so a block kept as
    /// its markup after all can take back what its mapping counted.
    journal: Vec<(String, u64)>,
}

/// `ctx`, with every image it's asked about given the attachment ID `id` when the
/// markup didn't carry one: a block's `id` is surer than its image's class.
fn with_id<'x>(ctx: &'x HtmlCtx<'x>, id: Option<u64>) -> impl Fn(&ImgRef) -> Option<LinkRef> + 'x {
    move |img: &ImgRef| {
        (ctx.images)(&ImgRef {
            id: img.id.or(id),
            ..*img
        })
    }
}

fn the_block<'k>(kind: &'k FieldKind, slug: &str) -> Option<&'k BlockDef> {
    kind.block(slug).filter(|_| allows(kind, Feature::Block))
}

fn has_field(def: &BlockDef, name: &str) -> bool {
    def.fields.iter().any(|f| f.name == name)
}

/// The sub-fields of `def`'s array field `name`.
fn array_of<'d>(def: &'d BlockDef, name: &str) -> Option<&'d [crate::schema::Field]> {
    def.fields
        .iter()
        .find(|f| f.name == name)
        .and_then(|f| match &f.kind {
            FieldKind::Array { fields, .. } => Some(fields.as_slice()),
            _ => None,
        })
}

fn u64_attr(attrs: &Map<String, Value>, k: &str) -> Option<u64> {
    attrs.get(k).and_then(Value::as_u64)
}

fn set(attrs: &Map<String, Value>, k: &str) -> bool {
    attrs
        .get(k)
        .is_some_and(|v| !matches!(v, Value::Null | Value::Bool(false)) && v != "")
}

/// What of `b`'s markup its attributes explain; `opens` when the markup opens it.
fn markup(b: &WpBlock, opens: bool) -> BlockMarkup<'_> {
    BlockMarkup {
        class_name: class_name(b),
        opens,
        // What the editor writes as the outer element's style: `style`, and the sizes.
        styled: ["style", "width", "height", "minHeight"]
            .iter()
            .any(|k| set(&b.attrs, k)),
        anchor: set(&b.attrs, "anchor"),
    }
}

fn class_name(b: &WpBlock) -> &str {
    b.attrs
        .get("className")
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// What `plain` read: the text, whether any of it carried marks, whether anything but
/// text was left out.
#[derive(Default)]
struct Plain {
    text: String,
    marked: bool,
    dropped: bool,
}

/// The text of `v`'s paragraphs, headings, quotes and lists, a break as a space.
fn plain(v: &Value, out: &mut Plain) {
    match v["type"].as_str() {
        Some("text") => {
            out.text.push_str(v["text"].as_str().unwrap_or(""));
            out.marked |= v.get("marks").is_some();
            return;
        }
        Some("hardBreak") => return out.text.push(' '),
        Some("paragraph" | "heading") if !out.text.is_empty() => out.text.push(' '),
        Some(
            "doc" | "paragraph" | "heading" | "blockquote" | "bulletList" | "orderedList"
            | "listItem",
        ) => {}
        _ => {
            out.dropped = true;
            return;
        }
    }
    for child in v["content"].as_array().into_iter().flatten() {
        step();
        plain(child, out);
    }
}

/// `h` without the `<figure>` and `<blockquote>` tags a quote's own markup opens and
/// closes with: the quote is its own node.
fn strip_quote_tags(h: &str) -> &str {
    let mut h = h.trim();
    loop {
        step();
        let before = h.len();
        for tag in ["<blockquote", "<figure"] {
            if h.starts_with(tag)
                && let Some(end) = h.find('>')
            {
                h = h[end + 1..].trim_start();
            }
        }
        for tag in ["</blockquote>", "</figure>"] {
            if let Some(rest) = h.strip_suffix(tag) {
                h = rest.trim_end();
            }
        }
        if h.len() == before {
            return h;
        }
    }
}

/// Where the last `<figcaption>` in `own` is: its whole element and its content.
fn figcaption(own: &str) -> Option<(Range<usize>, Range<usize>)> {
    let at = own.rfind("<figcaption")?;
    let open = at + own[at..].find('>')? + 1;
    let close = open + own[open..].find("</figcaption>")?;
    Some((at..close + "</figcaption>".len(), open..close))
}

/// `b`'s own markup, outside the blocks it holds, in one piece.
fn own_html(b: &WpBlock) -> String {
    b.inner
        .iter()
        .filter_map(|c| match c {
            Chunk::Html(h) => Some(h.as_str()),
            Chunk::Block(_) => None,
        })
        .collect()
}

impl Conv<'_> {
    fn add(&mut self, kind: &str, n: u64) {
        if n > 0 {
            self.losses.add(kind, n);
            self.journal.push((kind.to_owned(), n));
        }
    }

    fn lose(&mut self, kind: &str) {
        self.add(kind, 1);
    }

    fn lose_in(&mut self, what: &str, block: &str) {
        self.lose(&format!("{what}:{block}"));
    }

    /// `losses` from S5, for markup inside `block` when there is one: the wrappers the
    /// block editor writes are left out, and a lost image link is named for the block.
    fn merge(&mut self, losses: Losses, block: Option<&str>) {
        for (kind, n) in losses.iter() {
            match (kind, block) {
                (k, Some(_)) if NOISE.contains(&k) => {}
                ("image-link", Some(block)) => self.add(&format!("image-link:{block}"), n),
                (k, _) => self.add(k, n),
            }
        }
    }

    /// Markup through S5, its nodes added to `out`; `parent` is the block it sits in,
    /// whose attributes explain the classes and style the editor wrote.
    fn html(
        &mut self,
        h: &str,
        ctx: &HtmlCtx,
        parent: Option<(&WpBlock, bool)>,
        out: &mut Vec<Value>,
    ) {
        if h.trim().is_empty() {
            return;
        }
        let (doc, losses) = match parent {
            Some((b, opens)) => from_block_html(h, ctx, markup(b, opens)),
            None => from_html(h, ctx),
        };
        self.merge(losses, parent.map(|(b, _)| b.name.as_str()));
        if let Value::Object(mut doc) = doc
            && let Some(Value::Array(content)) = doc.remove("content")
        {
            out.extend(content);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn chunks(
        &mut self,
        src: &str,
        chunks: &[Chunk],
        ctx: &HtmlCtx,
        depth: usize,
        parent: Option<&WpBlock>,
        top: bool,
        out: &mut Vec<Value>,
    ) {
        for (i, chunk) in chunks.iter().enumerate() {
            step();
            match chunk {
                Chunk::Html(h) => self.html(h, ctx, parent.map(|p| (p, i == 0)), out),
                Chunk::Block(b) => self.block(src, b, ctx, depth + 1, top, out),
            }
        }
    }

    /// `b`, read from `src`, at `depth` (the body's own blocks are 1 deep), added to `out`.
    /// A block whose nodes go straight into a document (`top`) is checked against that
    /// document's field on its own, so one the field won't take is kept as its markup
    /// alone, not with the blocks around it.
    fn block(
        &mut self,
        src: &str,
        b: &WpBlock,
        ctx: &HtmlCtx,
        depth: usize,
        top: bool,
        out: &mut Vec<Value>,
    ) {
        self.summary.saw(&b.name);
        let before = out.len();
        let mark = self.journal.len();
        let keep = if b.whole {
            Some(None)
        } else if depth > MAX_BLOCK_DEPTH {
            Some(Some("too-deep".to_owned()))
        } else {
            match self.map(src, b, ctx, depth, top, out) {
                Mapped::Done => None,
                Mapped::Keep(why) => Some(why),
            }
        };
        let kept = match keep {
            Some(why) => {
                self.fall_back(src, b, ctx, out, before, mark, why);
                true
            }
            None if top && out.len() > before => {
                let alone = json!({"type": "doc", "content": out[before..].to_vec()});
                let unfit = validate(&alone, ctx.kind, "body").is_err();
                if unfit {
                    let why = format!("unfit:{}", b.name);
                    self.fall_back(src, b, ctx, out, before, mark, Some(why));
                }
                unfit
            }
            None => false,
        };
        if kept || out[before..].iter().any(is_raw) {
            self.summary.kept(&b.name);
        }
        #[cfg(test)]
        if out.len() == before && self.journal.len() == mark {
            SILENT.with(|s| s.borrow_mut().push(src[b.span.clone()].to_owned()));
        }
    }

    /// `b` as its original markup, in place of what its mapping added since `before` and
    /// counted since `mark`, with `why` counted instead.
    #[allow(clippy::too_many_arguments)]
    fn fall_back(
        &mut self,
        src: &str,
        b: &WpBlock,
        ctx: &HtmlCtx,
        out: &mut Vec<Value>,
        before: usize,
        mark: usize,
        why: Option<String>,
    ) {
        out.truncate(before);
        for (kind, n) in self.journal.drain(mark..) {
            step();
            self.losses.take_back(&kind, n);
        }
        if let Some(why) = why {
            self.lose(&why);
        }
        let how = raw_as(ctx.kind);
        if how != RawAs::Block {
            self.lose("no-html-block");
        }
        out.push(raw_node(how, src[b.span.clone()].replace('\0', "\u{fffd}")));
    }

    /// `b` mapped as S6's table says, into `out`.
    fn map(
        &mut self,
        src: &str,
        b: &WpBlock,
        ctx: &HtmlCtx,
        depth: usize,
        top: bool,
        out: &mut Vec<Value>,
    ) -> Mapped {
        let name = b.name.as_str();
        let short = match name.strip_prefix("core/") {
            Some(s) => s,
            None if name.starts_with("core-embed/") => "embed",
            None => "",
        };
        if matches!(short, "more" | "nextpage" | "spacer") {
            self.lose_in("dropped", name);
            return Mapped::Done;
        }
        let mapped = matches!(
            short,
            "paragraph"
                | "heading"
                | "list"
                | "list-item"
                | "quote"
                | "pullquote"
                | "code"
                | "preformatted"
                | "table"
                | "separator"
                | "verse"
                | "image"
                | "gallery"
                | "embed"
                | "buttons"
                | "button"
                | "columns"
                | "column"
                | "group"
                | "cover"
                | "media-text"
                | "row"
                | "stack"
                | "html"
                | "shortcode"
                | "block"
        );
        if !mapped {
            return Mapped::Keep(Some(format!("block:{name}")));
        }
        self.attr_losses(b);
        let mut others = Vec::new();
        let done = match short {
            "quote" | "pullquote" => {
                self.quote(src, b, ctx, depth, out);
                Mapped::Done
            }
            "verse" => {
                let html = self.flatten(b, &mut others);
                self.verse(&html, b, ctx, out);
                Mapped::Done
            }
            "image" => {
                let images = with_id(ctx, u64_attr(&b.attrs, "id"));
                let sub = HtmlCtx {
                    kind: ctx.kind,
                    images: &images,
                    internal: ctx.internal,
                };
                if ["sizeSlug", "width", "height", "scale", "aspectRatio"]
                    .iter()
                    .any(|k| set(&b.attrs, k) && b.attrs[*k] != "full")
                {
                    self.lose_in("size", name);
                }
                let html = self.flatten(b, &mut others);
                self.html(&html, &sub, Some((b, true)), out);
                Mapped::Done
            }
            "gallery" => self.gallery(src, b, ctx, depth, top, out),
            "embed" => self.embed(b, ctx, out),
            "buttons" | "button" => self.buttons(src, b, ctx, depth, top, out),
            "columns" => self.columns(src, b, ctx, depth, out),
            "column" | "group" | "cover" | "media-text" | "row" | "stack" => {
                self.unwrap(src, b, ctx, depth, top, out);
                Mapped::Done
            }
            "html" => {
                let markup = self.flatten(b, &mut others);
                let markup = markup.trim_matches(|c| c == '\n' || c == '\r');
                if !markup.trim().is_empty() {
                    let how = raw_as(ctx.kind);
                    if how != RawAs::Block {
                        self.lose("no-html-block");
                    }
                    out.push(raw_node(how, markup.replace('\0', "\u{fffd}")));
                }
                Mapped::Done
            }
            "shortcode" => {
                let html = self.flatten(b, &mut others);
                self.html(&html, ctx, None, out);
                Mapped::Done
            }
            "block" => self.shared(b, ctx, depth, top, out),
            _ => {
                let html = self.flatten(b, &mut others);
                self.html(&html, ctx, Some((b, true)), out);
                Mapped::Done
            }
        };
        if matches!(done, Mapped::Done) {
            for n in others {
                self.block(src, n, ctx, depth + 1, top, out);
            }
        }
        done
    }

    /// What `b` holds as one piece of markup, the HTML-at-heart blocks inside it read as
    /// the markup they wrote; any other block inside it goes in `others`, to be mapped
    /// on its own.
    fn flatten<'b>(&mut self, b: &'b WpBlock, others: &mut Vec<&'b WpBlock>) -> String {
        let mut out = String::new();
        self.flatten_into(b, &mut out, others);
        out
    }

    fn flatten_into<'b>(
        &mut self,
        b: &'b WpBlock,
        out: &mut String,
        others: &mut Vec<&'b WpBlock>,
    ) {
        for chunk in &b.inner {
            step();
            match chunk {
                Chunk::Html(h) => out.push_str(h),
                Chunk::Block(n) if !n.whole && HEART.contains(&n.name.as_str()) => {
                    self.summary.saw(&n.name);
                    self.attr_losses(n);
                    self.flatten_into(n, out, others);
                }
                Chunk::Block(n) => others.push(n),
            }
        }
    }

    /// Counts the attributes of `b` that rich text has no place for.
    fn attr_losses(&mut self, b: &WpBlock) {
        let a = &b.attrs;
        let style = |k: &str| a.get("style").and_then(|s| s.get(k)).is_some();
        // Style keys counted below; any other is counted as `style`.
        const STYLE_KEYS: &[&str] = &[
            "color",
            "elements",
            "typography",
            "spacing",
            "border",
            "dimensions",
            "shadow",
            "background",
        ];
        let other_style = a
            .get("style")
            .and_then(Value::as_object)
            .is_some_and(|o| o.keys().any(|k| !STYLE_KEYS.contains(&k.as_str())));
        let any = |ks: &[&str]| ks.iter().any(|k| set(a, k));
        let mut lost: Vec<&str> = Vec::new();
        if any(&["align", "textAlign", "justification"]) {
            lost.push("alignment");
        }
        if any(&["textColor", "backgroundColor", "gradient", "borderColor"])
            || style("color")
            || style("elements")
        {
            lost.push("colour");
        }
        if any(&["fontSize", "fontFamily"]) || style("typography") {
            lost.push("font");
        }
        if a.get("dropCap") == Some(&Value::Bool(true)) {
            lost.push("drop-cap");
        }
        if set(a, "layout") || set(a, "hasFixedLayout") {
            lost.push("layout");
        }
        if set(a, "verticalAlignment") {
            lost.push("vertical-alignment");
        }
        if ["spacing", "border", "dimensions", "shadow"]
            .iter()
            .any(|k| style(k))
        {
            lost.push("spacing");
        }
        if style("background") {
            lost.push("background");
        }
        if set(a, "anchor") {
            lost.push("anchor");
        }
        let mut variant = false;
        let mut custom = false;
        for c in class_name(b).split_ascii_whitespace() {
            step();
            match c {
                c if c.starts_with("is-style-") => variant = true,
                // What an embed's aspect ratio is written as: counted as that.
                c if c.starts_with("wp-embed-aspect-") || c == "wp-has-aspect-ratio" => {}
                _ => custom = true,
            }
        }
        if variant || other_style {
            lost.push("style");
        }
        if custom {
            lost.push("class");
        }
        for what in lost {
            self.lose_in(what, &b.name);
        }
    }

    /// A quote or pullquote: a blockquote of what it holds, the blocks inside mapped.
    fn quote(&mut self, src: &str, b: &WpBlock, ctx: &HtmlCtx, depth: usize, out: &mut Vec<Value>) {
        if b.name == "core/pullquote" {
            self.lose_in("pullquote-style", &b.name);
        }
        if !b.inner.iter().any(|c| matches!(c, Chunk::Block(_))) {
            let html = own_html(b);
            return self.html(&html, ctx, Some((b, true)), out);
        }
        let mut kids = Vec::new();
        for chunk in &b.inner {
            step();
            match chunk {
                Chunk::Html(h) => self.html(strip_quote_tags(h), ctx, Some((b, false)), &mut kids),
                Chunk::Block(n) => self.block(src, n, ctx, depth + 1, false, &mut kids),
            }
        }
        if kids.is_empty() {
            return;
        }
        if allows(ctx.kind, Feature::Blockquote) {
            out.push(json!({"type": "blockquote", "content": kids}));
        } else {
            self.lose("feature:blockquote");
            out.extend(kids);
        }
    }

    /// A verse: its lines as one paragraph with hard breaks, its marks kept.
    fn verse(&mut self, html: &str, b: &WpBlock, ctx: &HtmlCtx, out: &mut Vec<Value>) {
        let trimmed = html.trim();
        let body = match trimmed
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("<pre"))
        {
            true => {
                let open = trimmed.find('>').map_or(trimmed.len(), |p| p + 1);
                let close = trimmed
                    .rfind("</pre>")
                    .filter(|c| *c >= open)
                    .unwrap_or(trimmed.len());
                &trimmed[open..close]
            }
            false => trimmed,
        };
        if body.contains("  ") || body.contains('\t') || body.contains("\n ") {
            self.lose_in("whitespace", &b.name);
        }
        let body = body.replace("\r\n", "\n").replace('\n', "<br>");
        self.html(&format!("<p>{body}</p>"), ctx, Some((b, false)), out);
    }

    /// The text of markup `html`, a caption or a button, read for `block`: marks dropped
    /// and counted (`marks` names the loss), anything but text dropped and counted.
    fn text_of(
        &mut self,
        html: &str,
        ctx: &HtmlCtx,
        (b, opens): (&WpBlock, bool),
        marks: &str,
    ) -> (String, Value) {
        let (doc, losses) = from_block_html(
            html,
            &HtmlCtx {
                kind: &ANY,
                images: &|_| None,
                internal: ctx.internal,
            },
            markup(b, opens),
        );
        // What wasn't text is counted once, as `content`, not as each element it was.
        let mut kept = Losses::default();
        for (kind, n) in losses.iter() {
            if !kind.starts_with("element:")
                && !matches!(kind, "no-html-block" | "feature:table" | "image-link")
            {
                kept.add(kind, n);
            }
        }
        self.merge(kept, Some(&b.name));
        let mut p = Plain::default();
        plain(&doc, &mut p);
        if p.marked {
            self.lose_in(marks, &b.name);
        }
        if p.dropped {
            self.lose_in("content", &b.name);
        }
        (p.text.trim().to_owned(), doc)
    }

    /// The caption of `b` from the last `<figcaption>` in its own markup `own`.
    fn caption(&mut self, own: &str, b: &WpBlock, ctx: &HtmlCtx) -> Option<String> {
        let (_, inner) = figcaption(own)?;
        let (text, _) = self.text_of(
            &format!("<p>{}</p>", &own[inner]),
            ctx,
            (b, false),
            "caption-format",
        );
        (!text.is_empty()).then_some(text)
    }

    /// A gallery: its images, those brought in from the collection the field's `gallery`
    /// block holds, and its caption; the other blocks and markup it holds after it.
    fn gallery(
        &mut self,
        src: &str,
        b: &WpBlock,
        ctx: &HtmlCtx,
        depth: usize,
        top: bool,
        out: &mut Vec<Value>,
    ) -> Mapped {
        let (Some(def), Some(holds)) = (the_block(ctx.kind, "gallery"), gallery_holds(ctx.kind))
        else {
            return Mapped::Keep(Some(format!("kept:{}", b.name)));
        };
        let mut ids: Vec<u64> = Vec::new();
        let mut others = Vec::new();
        for chunk in &b.inner {
            step();
            if let Chunk::Block(n) = chunk {
                match u64_attr(&n.attrs, "id") {
                    Some(id) if n.name == "core/image" && !n.whole => {
                        self.summary.saw(&n.name);
                        ids.push(id);
                    }
                    _ => others.push(n),
                }
            }
        }
        // Galleries before 2021 name their images in `ids`, their markup plain HTML.
        let old = ids.is_empty();
        if old {
            ids = b
                .attrs
                .get("ids")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .take(GALLERY_IDS)
                .collect();
        }
        let mut seen = HashSet::new();
        ids.retain(|id| seen.insert(*id));
        ids.truncate(GALLERY_IDS);
        let mut images = Vec::new();
        for id in &ids {
            step();
            let img = ImgRef {
                id: Some(*id),
                ..ImgRef::default()
            };
            if let Some(LinkRef::Doc { collection, id }) = (ctx.images)(&img)
                && collection == holds
            {
                images.push(Value::String(id.to_string()));
            }
        }
        if images.is_empty() {
            return Mapped::Keep(Some(format!("kept:{}", b.name)));
        }
        self.add("gallery-image", (ids.len() - images.len()) as u64);
        if set(&b.attrs, "columns") {
            self.lose_in("columns", &b.name);
        }
        if b.attrs.contains_key("imageCrop") {
            self.lose_in("crop", &b.name);
        }
        if b.attrs
            .get("linkTo")
            .and_then(Value::as_str)
            .is_some_and(|l| l != "none")
        {
            self.lose_in("image-link", &b.name);
        }
        let mut own = own_html(b);
        let mut fields = json!({"images": images});
        if has_field(def, "caption")
            && let Some(c) = self.caption(&own, b, ctx)
        {
            fields["caption"] = c.into();
        }
        out.push(json!({"type": "block", "attrs": {"blockType": "gallery", "fields": fields}}));
        // An old gallery's markup is its images; a new one's is a frame and a caption,
        // and anything else in it stays, after it.
        if !old {
            if let Some((whole, _)) = figcaption(&own) {
                own.replace_range(whole, "");
            }
            self.html(&own, ctx, Some((b, true)), out);
        }
        for n in others {
            self.block(src, n, ctx, depth + 1, top, out);
        }
        Mapped::Done
    }

    /// An embed: its URL, provider and caption.
    fn embed(&mut self, b: &WpBlock, ctx: &HtmlCtx, out: &mut Vec<Value>) -> Mapped {
        let Some(def) = the_block(ctx.kind, "embed") else {
            return Mapped::Keep(Some(format!("kept:{}", b.name)));
        };
        let url = b
            .attrs
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let url = encode_quotes(url);
        if !web_url(&url) {
            return Mapped::Keep(Some("unsafe-link".into()));
        }
        let slug = |s: &str| {
            (!s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'))
            .then(|| s.to_owned())
        };
        let named = b
            .attrs
            .get("providerNameSlug")
            .and_then(Value::as_str)
            .and_then(slug)
            .or_else(|| b.name.strip_prefix("core-embed/").and_then(slug))
            .or_else(|| provider(&url).map(str::to_owned));
        if class_name(b).contains("wp-embed-aspect-") {
            self.lose_in("aspect-ratio", &b.name);
        }
        let mut fields = json!({"url": url});
        if has_field(def, "provider")
            && let Some(p) = named
        {
            fields["provider"] = p.into();
        }
        if has_field(def, "caption")
            && let Some(c) = self.caption(&own_html(b), b, ctx)
        {
            fields["caption"] = c.into();
        }
        out.push(json!({"type": "block", "attrs": {"blockType": "embed", "fields": fields}}));
        Mapped::Done
    }

    /// One button as a row of `{text, url, newTab}`, or `None` when it holds nothing;
    /// blocks inside it go in `others`.
    fn button<'b>(
        &mut self,
        n: &'b WpBlock,
        ctx: &HtmlCtx,
        sub: &[crate::schema::Field],
        others: &mut Vec<&'b WpBlock>,
    ) -> Option<Value> {
        let has = |f: &str| sub.iter().any(|s| s.name == f);
        let html = self.flatten(n, others);
        let (text, doc) = self.text_of(&html, ctx, (n, true), "text-format");
        let mut links: Vec<Value> = Vec::new();
        super::each_node(&doc, &mut |node| {
            for m in node["marks"].as_array().into_iter().flatten() {
                if m["type"] == "link" && !links.contains(&m["attrs"]) {
                    links.push(m["attrs"].clone());
                }
            }
        });
        if links.len() > 1 {
            self.lose_in("extra-link", &n.name);
        }
        let mut row = Map::new();
        if has("text") && !text.is_empty() {
            row.insert("text".into(), text.into());
        }
        if let Some(link) = links.first() {
            if has("url")
                && let Some(href) = link["href"].as_str()
            {
                row.insert("url".into(), href.into());
            }
            if has("newTab") && link["newTab"] == true {
                row.insert("newTab".into(), true.into());
            }
        }
        if row.is_empty() {
            self.lose_in("empty", &n.name);
            return None;
        }
        Some(Value::Object(row))
    }

    /// Buttons, or one button on its own: a row of `{text, url, newTab}` each; any other
    /// block inside mapped on its own, after them.
    fn buttons(
        &mut self,
        src: &str,
        b: &WpBlock,
        ctx: &HtmlCtx,
        depth: usize,
        top: bool,
        out: &mut Vec<Value>,
    ) -> Mapped {
        let Some(sub) = the_block(ctx.kind, "buttons").and_then(|def| array_of(def, "buttons"))
        else {
            return Mapped::Keep(Some(format!("kept:{}", b.name)));
        };
        let mut rows = Vec::new();
        let mut others = Vec::new();
        if b.name == "core/button" {
            rows.extend(self.button(b, ctx, sub, &mut others));
        } else {
            for chunk in &b.inner {
                step();
                if let Chunk::Block(n) = chunk {
                    if n.name == "core/button" && !n.whole {
                        self.summary.saw(&n.name);
                        self.attr_losses(n);
                        rows.extend(self.button(n, ctx, sub, &mut others));
                    } else {
                        others.push(n);
                    }
                }
            }
        }
        if !rows.is_empty() {
            out.push(json!({"type": "block", "attrs": {"blockType": "buttons",
                "fields": {"buttons": rows}}}));
        }
        // The frame the editor writes around buttons holds nothing; anything else stays.
        if b.name == "core/buttons" {
            self.html(&own_html(b), ctx, Some((b, true)), out);
        }
        for n in others {
            self.block(src, n, ctx, depth + 1, top, out);
        }
        Mapped::Done
    }

    /// Columns: a row of `{width, content}` for each column, its content rich text for
    /// the field the `columns` block's `content` is; markup or a block between columns
    /// is a row of its own.
    fn columns(
        &mut self,
        src: &str,
        b: &WpBlock,
        ctx: &HtmlCtx,
        depth: usize,
        out: &mut Vec<Value>,
    ) -> Mapped {
        let kept = || Mapped::Keep(Some(format!("kept:{}", b.name)));
        let Some(sub) = the_block(ctx.kind, "columns").and_then(|def| array_of(def, "columns"))
        else {
            return kept();
        };
        let Some(kind) = sub
            .iter()
            .find(|f| f.name == "content")
            .map(|f| &f.kind)
            .filter(|k| matches!(k, FieldKind::RichText { .. }))
        else {
            return kept();
        };
        let has_width = sub.iter().any(|f| f.name == "width");
        let inner = HtmlCtx {
            kind,
            images: ctx.images,
            internal: ctx.internal,
        };
        let mut rows = Vec::new();
        for (i, chunk) in b.inner.iter().enumerate() {
            step();
            let mut content = Vec::new();
            let mut row = Map::new();
            match chunk {
                Chunk::Html(h) => {
                    self.html(h, &inner, Some((b, i == 0)), &mut content);
                    // Markup between columns is a column of its own.
                    if i > 0 && !content.is_empty() {
                        self.lose_in("layout", &b.name);
                    }
                }
                Chunk::Block(n)
                    if n.name == "core/column" && !n.whole && depth < MAX_BLOCK_DEPTH =>
                {
                    self.summary.saw(&n.name);
                    self.attr_losses(n);
                    self.chunks(
                        src,
                        &n.inner,
                        &inner,
                        depth + 1,
                        Some(n),
                        true,
                        &mut content,
                    );
                    let width = match n.attrs.get("width") {
                        Some(Value::String(w)) => Some(w.trim().to_owned()),
                        Some(Value::Number(w)) => Some(format!("{w}%")),
                        _ => None,
                    };
                    match width {
                        Some(w) if !w.is_empty() && w.len() <= 32 && !w.contains('\0') => {
                            if has_width {
                                row.insert("width".into(), w.into());
                            }
                        }
                        None => {}
                        Some(_) => self.lose_in("width", &n.name),
                    }
                    if content.is_empty() && row.is_empty() {
                        continue;
                    }
                }
                Chunk::Block(n) => self.block(src, n, &inner, depth + 1, true, &mut content),
            }
            if content.is_empty() && row.is_empty() {
                continue;
            }
            row.insert("content".into(), json!({"type": "doc", "content": content}));
            rows.push(Value::Object(row));
        }
        if !rows.is_empty() {
            out.push(json!({"type": "block", "attrs": {"blockType": "columns",
                "fields": {"columns": rows}}}));
        }
        Mapped::Done
    }

    /// A block that only arranges what it holds: that, in order. A cover's background is
    /// dropped; a media and text block's image is kept.
    fn unwrap(
        &mut self,
        src: &str,
        b: &WpBlock,
        ctx: &HtmlCtx,
        depth: usize,
        top: bool,
        out: &mut Vec<Value>,
    ) {
        let a = &b.attrs;
        let cover = b.name == "core/cover";
        if cover {
            if ["url", "id", "backgroundType"].iter().any(|k| set(a, k)) {
                self.lose_in("background", &b.name);
            }
            if [
                "dimRatio",
                "overlayColor",
                "customOverlayColor",
                "gradient",
                "customGradient",
            ]
            .iter()
            .any(|k| set(a, k))
            {
                self.lose_in("overlay", &b.name);
            }
        }
        if b.name == "core/media-text"
            && [
                "mediaPosition",
                "mediaWidth",
                "isStackedOnMobile",
                "imageFill",
                "focalPoint",
            ]
            .iter()
            .any(|k| set(a, k))
        {
            self.lose_in("layout", &b.name);
        }
        let images = with_id(ctx, u64_attr(a, "mediaId"));
        let media = HtmlCtx {
            kind: ctx.kind,
            images: &images,
            internal: ctx.internal,
        };
        for (i, chunk) in b.inner.iter().enumerate() {
            step();
            match chunk {
                Chunk::Html(h) if cover => self.cover_html(h, ctx, (b, i == 0), out),
                Chunk::Html(h) => self.html(h, &media, Some((b, i == 0)), out),
                Chunk::Block(n) => self.block(src, n, ctx, depth + 1, top, out),
            }
        }
    }

    /// A cover's own markup through S5, its background left out: the image or video the
    /// editor wrote from the cover's `url` and the span that dims it (counted, as
    /// `background` and `overlay`, from its attributes).
    fn cover_html(
        &mut self,
        h: &str,
        ctx: &HtmlCtx,
        (b, opens): (&WpBlock, bool),
        out: &mut Vec<Value>,
    ) {
        const MARK: &str = "wp-block-cover__";
        if h.trim().is_empty() {
            return;
        }
        let images = |img: &ImgRef| match img
            .class
            .is_some_and(|c| c.contains("wp-block-cover__image-background"))
        {
            true => None,
            false => (ctx.images)(img),
        };
        let sub = HtmlCtx {
            kind: ctx.kind,
            images: &images,
            internal: ctx.internal,
        };
        let (doc, mut losses) = from_block_html(h, &sub, markup(b, opens));
        let Value::Object(mut doc) = doc else { return };
        let Some(Value::Array(content)) = doc.remove("content") else {
            return;
        };
        for node in content {
            step();
            let code = node
                .pointer("/attrs/fields/code")
                .or_else(|| node.pointer("/content/0/text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let background = code.contains(MARK)
                && ["<img", "<video"].iter().any(|t| code.starts_with(t))
                && !code[1..].contains('<');
            if !background {
                out.push(node);
                continue;
            }
            let tag = if code.starts_with("<img") {
                "img"
            } else {
                "video"
            };
            losses.take_back(&format!("element:{tag}"), 1);
            if raw_as(ctx.kind) != RawAs::Block {
                losses.take_back("no-html-block", 1);
            }
        }
        let dims = h.matches("wp-block-cover__background").count() as u64;
        losses.take_back("unwrapped:span", dims);
        // The dimming span is `aria-hidden`, as the editor writes it.
        let hidden = h.matches("aria-hidden").count() as u64;
        losses.take_back("attribute", dims.min(hidden));
        self.merge(losses, Some(&b.name));
    }

    /// A shared block: the content of the `wp_block` item it refers to, inlined.
    fn shared(
        &mut self,
        b: &WpBlock,
        ctx: &HtmlCtx,
        depth: usize,
        top: bool,
        out: &mut Vec<Value>,
    ) -> Mapped {
        let keep = |why: &str| Mapped::Keep(Some(why.to_owned()));
        let Some(id) = u64_attr(&b.attrs, "ref") else {
            return keep("shared-block-missing");
        };
        if self.expanding.contains(&id) || self.expanding.len() >= SHARED_DEPTH {
            return keep("shared-block-loop");
        }
        if self.shared_left == 0 {
            return keep("too-large:core/block");
        }
        let body = match self.shared.get(&id) {
            Some(Shared::Body(body)) => body.clone(),
            Some(Shared::Missing) => return keep("shared-block-missing"),
            Some(Shared::Large) => return keep("too-large:core/block"),
            None => match (self.reusable)(id) {
                None => {
                    self.shared.insert(id, Shared::Missing);
                    return keep("shared-block-missing");
                }
                // The budget only shrinks: past it once, past it for good.
                Some(body) if body.len() > self.shared_left => {
                    self.shared.insert(id, Shared::Large);
                    return keep("too-large:core/block");
                }
                Some(body) => {
                    let body: Rc<str> = body.into();
                    self.shared.insert(id, Shared::Body(body.clone()));
                    body
                }
            },
        };
        if body.len() > self.shared_left {
            return keep("too-large:core/block");
        }
        self.shared_left -= body.len();
        let (chunks, losses) = parse_blocks(&body);
        if losses.get("too-large") > 0 {
            return keep("too-large:core/block");
        }
        self.merge(losses, None);
        self.lose("shared-block");
        self.expanding.push(id);
        self.chunks(&body, &chunks, ctx, depth, None, top, out);
        self.expanding.pop();
        Mapped::Done
    }
}
