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
//! blocks is kept whole. The tree is built on a heap stack, never by recursion.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use serde_json::{Map, Value, json};

use super::html_in::{
    GALLERY_IDS, HtmlCtx, ImgRef, Losses, MAX_HTML, RawAs, allows, from_html, gallery_holds,
    provider, raw_as, raw_node, web_url, whole,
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

/// `content`, a block editor body, as a rich text value for `ctx.kind`, what didn't carry
/// over, and the blocks it held. `reusable` gives a shared block's (`wp_block` item's)
/// content by its ID. Each row of S6's table maps as it says; the loss kinds beyond S5's
/// (`Losses`) name the block they came from, as `<what>:<block>`:
///
/// - `alignment`, `colour`, `font`, `drop-cap`, `layout`, `vertical-alignment`,
///   `spacing`, `style` (an `is-style-*` variant), `class` (a custom class), `anchor`:
///   attributes with no place in rich text.
/// - `pullquote-style`, `whitespace` (a verse's spaces past its line breaks), `size` and
///   `image-link` (an image's), `columns` and `crop` (a gallery's), `aspect-ratio` (an
///   embed's), `background` and `overlay` (a cover's), `width` (a column's, unreadable),
///   `caption-format` (a caption's marks, kept as plain text).
/// - `block:<name>`: a block with no node, kept as its markup; `dropped:<name>`: `more`,
///   `nextpage` and `spacer`, which rich text has no use for; `unfit:<name>`: a block
///   whose mapping the field wouldn't take (nested too deep, a caption too long), kept
///   as its markup.
/// - `shared-block`: a shared block inlined, no longer shared; `shared-block-missing`,
///   `shared-block-loop` (one holding itself, or nested past `SHARED_DEPTH`) and
///   `too-large:core/block` (past `SHARED_BYTES`): kept as its comment.
/// - And the parser's (`parse_blocks`).
pub fn from_blocks(
    content: &str,
    ctx: &HtmlCtx,
    reusable: &dyn Fn(u64) -> Option<String>,
) -> (Value, Losses, BlockSummary) {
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
    };
    let mut out = Vec::new();
    let mut nodes = 0;
    for chunk in &chunks {
        step();
        let before = out.len();
        match chunk {
            Chunk::Html(h) => conv.html(h, ctx, None, &mut out),
            Chunk::Block(b) => conv.block(content, b, ctx, 1, &mut out),
        }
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

/// A rich text kind with every feature, for reading a button's link and text.
static ANY: LazyLock<FieldKind> = LazyLock::new(|| FieldKind::RichText {
    features: None,
    relation_to: Vec::new(),
    blocks: Vec::new(),
    upload: None,
});

/// Losses S5 counts on markup the block editor wrote from the block's own attributes
/// (which are counted instead), or that it wrote around what it holds.
const NOISE: &[&str] = &[
    "class",
    "style",
    "attribute",
    "unwrapped:div",
    "unwrapped:figure",
    "unwrapped:figcaption",
];

struct Conv<'r> {
    reusable: &'r dyn Fn(u64) -> Option<String>,
    losses: Losses,
    summary: BlockSummary,
    /// Bytes of shared blocks that may still be inlined.
    shared_left: usize,
    /// The shared blocks being inlined, outermost first.
    expanding: Vec<u64>,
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

/// The text of `doc`'s text nodes, a break as a space, and whether any carried marks.
fn plain(v: &Value, out: &mut String, marked: &mut bool) {
    match v["type"].as_str() {
        Some("text") => {
            out.push_str(v["text"].as_str().unwrap_or(""));
            *marked |= v.get("marks").is_some();
        }
        Some("hardBreak") => out.push(' '),
        Some("paragraph" | "heading") if !out.is_empty() => out.push(' '),
        _ => {}
    }
    for child in v["content"].as_array().into_iter().flatten() {
        step();
        plain(child, out, marked);
    }
}

impl Conv<'_> {
    fn lose(&mut self, kind: &str) {
        self.losses.add(kind, 1);
    }

    fn lose_in(&mut self, what: &str, block: &str) {
        self.lose(&format!("{what}:{block}"));
    }

    /// `losses` from S5, for markup inside `block` when there is one: the noise the block
    /// editor writes is left out, and a lost image link is named for the block.
    fn merge(&mut self, losses: Losses, block: Option<&str>) {
        let Some(block) = block else {
            return self.losses.merge(losses);
        };
        for (kind, n) in losses.iter() {
            match kind {
                k if NOISE.contains(&k) => {}
                "image-link" => self.losses.add(&format!("image-link:{block}"), n),
                k => self.losses.add(k, n),
            }
        }
    }

    /// Markup through S5, its nodes added to `out`; `block` is the block it sits in.
    fn html(&mut self, h: &str, ctx: &HtmlCtx, block: Option<&str>, out: &mut Vec<Value>) {
        if h.trim().is_empty() {
            return;
        }
        let (doc, losses) = from_html(h, ctx);
        self.merge(losses, block);
        if let Value::Object(mut doc) = doc
            && let Some(Value::Array(content)) = doc.remove("content")
        {
            out.extend(content);
        }
    }

    fn chunks(
        &mut self,
        src: &str,
        chunks: &[Chunk],
        ctx: &HtmlCtx,
        depth: usize,
        block: Option<&str>,
        out: &mut Vec<Value>,
    ) {
        for chunk in chunks {
            step();
            match chunk {
                Chunk::Html(h) => self.html(h, ctx, block, out),
                Chunk::Block(b) => self.block(src, b, ctx, depth + 1, out),
            }
        }
    }

    /// `b`, read from `src`, at `depth` (the body's own blocks are 1 deep), added to `out`.
    /// One of the body's own blocks is checked against the field on its own, so one the
    /// field won't take is kept as its markup, not the whole body.
    fn block(&mut self, src: &str, b: &WpBlock, ctx: &HtmlCtx, depth: usize, out: &mut Vec<Value>) {
        self.summary.saw(&b.name);
        let before = out.len();
        let mut kept = if b.whole {
            true
        } else if depth > MAX_BLOCK_DEPTH {
            self.lose("too-deep");
            true
        } else {
            self.map(src, b, ctx, depth, out)
        };
        if kept {
            self.keep(src, b, ctx, out);
        }
        if depth == 1 && !kept {
            let alone = json!({"type": "doc", "content": out[before..].to_vec()});
            if validate(&alone, ctx.kind, "body").is_err() {
                out.truncate(before);
                self.lose_in("unfit", &b.name);
                self.keep(src, b, ctx, out);
                kept = true;
            }
        }
        if kept || out[before..].iter().any(is_raw) {
            self.summary.kept(&b.name);
        }
    }

    /// `b` as its original markup.
    fn keep(&mut self, src: &str, b: &WpBlock, ctx: &HtmlCtx, out: &mut Vec<Value>) {
        let how = raw_as(ctx.kind);
        if how != RawAs::Block {
            self.lose("no-html-block");
        }
        out.push(raw_node(how, src[b.span.clone()].replace('\0', "\u{fffd}")));
    }

    /// `b` mapped as S6's table says, into `out`; `true` when it should be kept as its
    /// markup instead (and nothing was added).
    fn map(
        &mut self,
        src: &str,
        b: &WpBlock,
        ctx: &HtmlCtx,
        depth: usize,
        out: &mut Vec<Value>,
    ) -> bool {
        let name = b.name.as_str();
        let short = match name.strip_prefix("core/") {
            Some(s) => s,
            None if name.starts_with("core-embed/") => "embed",
            None => "",
        };
        if matches!(short, "more" | "nextpage" | "spacer") {
            self.lose_in("dropped", name);
            return false;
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
            self.lose(&format!("block:{name}"));
            return true;
        }
        self.attr_losses(b);
        match short {
            "verse" => self.verse(src, b, ctx, out),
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
                let html = self.flatten(src, b);
                self.html(&html, &sub, Some(name), out);
            }
            "gallery" => return self.gallery(b, ctx, out),
            "embed" => return self.embed(b, ctx, out),
            "buttons" | "button" => return self.buttons(src, b, ctx, out),
            "columns" => return self.columns(src, b, ctx, depth, out),
            "column" | "group" | "cover" | "media-text" | "row" | "stack" => {
                self.unwrap(src, b, ctx, depth, out);
            }
            "html" => {
                let markup = self.flatten(src, b);
                let markup = markup.trim_matches(|c| c == '\n' || c == '\r');
                if !markup.trim().is_empty() {
                    let how = raw_as(ctx.kind);
                    if how != RawAs::Block {
                        self.lose("no-html-block");
                    }
                    out.push(raw_node(how, markup.replace('\0', "\u{fffd}")));
                }
            }
            "shortcode" => {
                let html = self.flatten(src, b);
                self.html(&html, ctx, None, out);
            }
            "block" => return self.shared(b, ctx, depth, out),
            _ => {
                if short == "pullquote" {
                    self.lose_in("pullquote-style", name);
                }
                let html = self.flatten(src, b);
                self.html(&html, ctx, Some(name), out);
            }
        }
        false
    }

    /// What `b` holds as one piece of markup, the blocks inside it read as the markup
    /// they wrote: what S6 sends through S5 for the blocks that are HTML at heart.
    fn flatten(&mut self, src: &str, b: &WpBlock) -> String {
        let mut out = String::new();
        self.flatten_into(src, b, &mut out);
        out
    }

    fn flatten_into(&mut self, src: &str, b: &WpBlock, out: &mut String) {
        for chunk in &b.inner {
            step();
            match chunk {
                Chunk::Html(h) => out.push_str(h),
                Chunk::Block(n) => {
                    self.summary.saw(&n.name);
                    if n.whole {
                        self.summary.kept(&n.name);
                        out.push_str(&src[n.span.clone()]);
                    } else {
                        self.attr_losses(n);
                        self.flatten_into(src, n, out);
                    }
                }
            }
        }
    }

    /// Counts the attributes of `b` that rich text has no place for.
    fn attr_losses(&mut self, b: &WpBlock) {
        let a = &b.attrs;
        let style = |k: &str| a.get("style").and_then(|s| s.get(k)).is_some();
        let any = |ks: &[&str]| ks.iter().any(|k| set(a, k));
        let mut lost: Vec<&str> = Vec::new();
        if any(&["align", "textAlign", "justification"]) {
            lost.push("alignment");
        }
        if any(&["textColor", "backgroundColor", "gradient", "borderColor"]) || style("color") {
            lost.push("colour");
        }
        if any(&["fontSize", "fontFamily"]) || style("typography") {
            lost.push("font");
        }
        if a.get("dropCap") == Some(&Value::Bool(true)) {
            lost.push("drop-cap");
        }
        if set(a, "layout") {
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
        if set(a, "anchor") {
            lost.push("anchor");
        }
        let classes = a.get("className").and_then(Value::as_str).unwrap_or("");
        let mut variant = false;
        let mut custom = false;
        for c in classes.split_ascii_whitespace() {
            step();
            match c {
                c if c.starts_with("is-style-") => variant = true,
                // What an embed's aspect ratio is written as: counted as that.
                c if c.starts_with("wp-embed-aspect-") || c == "wp-has-aspect-ratio" => {}
                _ => custom = true,
            }
        }
        if variant {
            lost.push("style");
        }
        if custom {
            lost.push("class");
        }
        for what in lost {
            self.lose_in(what, &b.name);
        }
    }

    /// A verse: its lines as one paragraph with hard breaks, its marks kept.
    fn verse(&mut self, src: &str, b: &WpBlock, ctx: &HtmlCtx, out: &mut Vec<Value>) {
        let html = self.flatten(src, b);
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
        self.html(&format!("<p>{body}</p>"), ctx, Some(&b.name), out);
    }

    /// The text of the last `<figcaption>` in `b`'s own markup, marks dropped (counted).
    fn caption(&mut self, b: &WpBlock) -> Option<String> {
        let own: String = b
            .inner
            .iter()
            .filter_map(|c| match c {
                Chunk::Html(h) => Some(h.as_str()),
                Chunk::Block(_) => None,
            })
            .collect();
        let at = own.rfind("<figcaption")?;
        let open = at + own[at..].find('>')? + 1;
        let close = open + own[open..].find("</figcaption>")?;
        let (doc, _) = from_html(
            &format!("<p>{}</p>", &own[open..close]),
            &HtmlCtx {
                kind: &ANY,
                images: &|_| None,
                internal: &|_| None,
            },
        );
        let mut text = String::new();
        let mut marked = false;
        plain(&doc, &mut text, &mut marked);
        if marked {
            self.lose_in("caption-format", &b.name);
        }
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }

    /// A gallery: its images, those brought in from the collection the field's `gallery`
    /// block holds, and its caption. `true` (keep it as markup) when none are.
    fn gallery(&mut self, b: &WpBlock, ctx: &HtmlCtx, out: &mut Vec<Value>) -> bool {
        let (Some(def), Some(holds)) = (the_block(ctx.kind, "gallery"), gallery_holds(ctx.kind))
        else {
            return true;
        };
        let mut ids: Vec<u64> = Vec::new();
        for chunk in &b.inner {
            step();
            if let Chunk::Block(n) = chunk {
                self.summary.saw(&n.name);
                match u64_attr(&n.attrs, "id") {
                    Some(id) if n.name == "core/image" && !n.whole => ids.push(id),
                    _ => {
                        self.summary.kept(&n.name);
                        self.lose(&format!("block:{}", n.name));
                    }
                }
            }
        }
        // Galleries before 2021 name their images in `ids`, their markup plain HTML.
        if ids.is_empty() {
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
            return true;
        }
        self.losses
            .add("gallery-image", (ids.len() - images.len()) as u64);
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
        let mut fields = json!({"images": images});
        if has_field(def, "caption")
            && let Some(c) = self.caption(b)
        {
            fields["caption"] = c.into();
        }
        out.push(json!({"type": "block", "attrs": {"blockType": "gallery", "fields": fields}}));
        false
    }

    /// An embed: its URL, provider and caption. `true` when the field has no `embed`
    /// block or the URL isn't a web page's.
    fn embed(&mut self, b: &WpBlock, ctx: &HtmlCtx, out: &mut Vec<Value>) -> bool {
        let Some(def) = the_block(ctx.kind, "embed") else {
            return true;
        };
        let url = b
            .attrs
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !web_url(url) {
            self.lose("unsafe-link");
            return true;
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
            .or_else(|| provider(url).map(str::to_owned));
        let classes = b
            .attrs
            .get("className")
            .and_then(Value::as_str)
            .unwrap_or("");
        if classes.contains("wp-embed-aspect-") {
            self.lose_in("aspect-ratio", &b.name);
        }
        let mut fields = json!({"url": url});
        if has_field(def, "provider")
            && let Some(p) = named
        {
            fields["provider"] = p.into();
        }
        if has_field(def, "caption")
            && let Some(c) = self.caption(b)
        {
            fields["caption"] = c.into();
        }
        out.push(json!({"type": "block", "attrs": {"blockType": "embed", "fields": fields}}));
        false
    }

    /// Buttons, or one button on its own: a row of `{text, url, newTab}` each.
    fn buttons(&mut self, src: &str, b: &WpBlock, ctx: &HtmlCtx, out: &mut Vec<Value>) -> bool {
        let Some(def) = the_block(ctx.kind, "buttons") else {
            return true;
        };
        let Some(sub) = array_of(def, "buttons") else {
            return true;
        };
        let has = |n: &str| sub.iter().any(|f| f.name == n);
        let mut rows = Vec::new();
        let mut one = |conv: &mut Self, n: &WpBlock| {
            let html = conv.flatten(src, n);
            let (doc, losses) = from_html(
                &html,
                &HtmlCtx {
                    kind: &ANY,
                    images: &|_| None,
                    internal: &|_| None,
                },
            );
            conv.losses.add("unsafe-link", losses.get("unsafe-link"));
            let mut text = String::new();
            let mut marked = false;
            plain(&doc, &mut text, &mut marked);
            let mut link = None;
            super::each_node(&doc, &mut |node| {
                for m in node["marks"].as_array().into_iter().flatten() {
                    if link.is_none() && m["type"] == "link" {
                        link = Some(m["attrs"].clone());
                    }
                }
            });
            let mut row = Map::new();
            let text = text.trim();
            if has("text") && !text.is_empty() {
                row.insert("text".into(), text.into());
            }
            if let Some(link) = link {
                if has("url")
                    && let Some(href) = link["href"].as_str()
                {
                    row.insert("url".into(), href.into());
                }
                if has("newTab") && link["newTab"] == true {
                    row.insert("newTab".into(), true.into());
                }
            }
            if !row.is_empty() {
                rows.push(Value::Object(row));
            }
        };
        if b.name == "core/button" {
            one(self, b);
        } else {
            for chunk in &b.inner {
                step();
                if let Chunk::Block(n) = chunk {
                    self.summary.saw(&n.name);
                    if n.name == "core/button" && !n.whole {
                        self.attr_losses(n);
                        one(self, n);
                    } else {
                        self.summary.kept(&n.name);
                        self.lose(&format!("block:{}", n.name));
                    }
                }
            }
        }
        if !rows.is_empty() {
            out.push(json!({"type": "block", "attrs": {"blockType": "buttons",
                "fields": {"buttons": rows}}}));
        }
        false
    }

    /// Columns: a row of `{width, content}` for each column, its content rich text for
    /// the field the `columns` block's `content` is.
    fn columns(
        &mut self,
        src: &str,
        b: &WpBlock,
        ctx: &HtmlCtx,
        depth: usize,
        out: &mut Vec<Value>,
    ) -> bool {
        let Some(def) = the_block(ctx.kind, "columns") else {
            return true;
        };
        let Some(sub) = array_of(def, "columns") else {
            return true;
        };
        let Some(kind) = sub.iter().find(|f| f.name == "content").map(|f| &f.kind) else {
            return true;
        };
        if !matches!(kind, FieldKind::RichText { .. }) {
            return true;
        }
        let has_width = sub.iter().any(|f| f.name == "width");
        let inner = HtmlCtx {
            kind,
            images: ctx.images,
            internal: ctx.internal,
        };
        let mut rows = Vec::new();
        for chunk in &b.inner {
            step();
            let Chunk::Block(n) = chunk else { continue };
            let mut content = Vec::new();
            let mut row = Map::new();
            if n.name == "core/column" && !n.whole && depth < MAX_BLOCK_DEPTH {
                self.summary.saw(&n.name);
                self.attr_losses(n);
                self.chunks(
                    src,
                    &n.inner,
                    &inner,
                    depth + 1,
                    Some(&n.name),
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
            } else {
                self.block(src, n, &inner, depth + 1, &mut content);
            }
            row.insert("content".into(), json!({"type": "doc", "content": content}));
            rows.push(Value::Object(row));
        }
        if !rows.is_empty() {
            out.push(json!({"type": "block", "attrs": {"blockType": "columns",
                "fields": {"columns": rows}}}));
        }
        false
    }

    /// A block that only arranges what it holds: that, in order. A cover's background is
    /// dropped; a media and text block's image is kept.
    fn unwrap(
        &mut self,
        src: &str,
        b: &WpBlock,
        ctx: &HtmlCtx,
        depth: usize,
        out: &mut Vec<Value>,
    ) {
        let a = &b.attrs;
        let cover = b.name == "core/cover";
        let holds_blocks = b.inner.iter().any(|c| matches!(c, Chunk::Block(_)));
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
        for chunk in &b.inner {
            step();
            match chunk {
                // The background image is in a cover's own markup: the blocks are its content.
                Chunk::Html(_) if cover && holds_blocks => {}
                Chunk::Html(h) => self.html(h, &media, Some(&b.name), out),
                Chunk::Block(n) => self.block(src, n, ctx, depth + 1, out),
            }
        }
    }

    /// A shared block: the content of the `wp_block` item it refers to, inlined. `true`
    /// when it can't be (missing, a loop, past the budget).
    fn shared(&mut self, b: &WpBlock, ctx: &HtmlCtx, depth: usize, out: &mut Vec<Value>) -> bool {
        let Some(id) = u64_attr(&b.attrs, "ref") else {
            self.lose("shared-block-missing");
            return true;
        };
        if self.expanding.contains(&id) || self.expanding.len() >= SHARED_DEPTH {
            self.lose("shared-block-loop");
            return true;
        }
        let Some(body) = (self.reusable)(id) else {
            self.lose("shared-block-missing");
            return true;
        };
        if body.len() > self.shared_left {
            self.lose("too-large:core/block");
            return true;
        }
        self.shared_left -= body.len();
        let (chunks, losses) = parse_blocks(&body);
        if losses.get("too-large") > 0 {
            self.lose("too-large:core/block");
            return true;
        }
        self.losses.merge(losses);
        self.lose("shared-block");
        self.expanding.push(id);
        self.chunks(&body, &chunks, ctx, depth, None, out);
        self.expanding.pop();
        false
    }
}
