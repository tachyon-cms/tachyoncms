//! Classic HTML to rich text (S5): a post body as WordPress stores it, its paragraphs
//! implied by blank lines, its markup and its shortcodes, turned into the rich text a
//! field holds.
//! What has no node is kept verbatim in an `html` block, and every loss is
//! counted by kind. The result passes `validate` for the field, as a saved body must.
//!
//! The parser is html5ever, building into an arena here rather than a tree of its own.
//! Its tree builder scans the open elements and the active formatting elements on many
//! tokens, so hostile nesting costs it the square of the input (W1-R46). The arena is
//! where that is bounded: nothing may nest deeper than `DOM_DEPTH`, no element may carry
//! more than `MAX_ATTRS` attributes, the tree holds at most `DOM_NODES` nodes, and the
//! calls the builder makes into it, which every scan of the open elements goes through,
//! are counted against the input's length. The input goes in a chunk at a time, and a
//! body past any of those is kept whole in one `html` block.

use std::borrow::Cow;
use std::cell::{Cell, Ref, RefCell};
use std::collections::BTreeMap;
use std::sync::LazyLock;

use ego_tree::iter::Edge;
use ego_tree::{NodeId, NodeRef, Tree};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::{Attribute, QualName, local_name, ns};
use serde_json::{Map, Value, json};

use super::{Feature, LinkRef, MAX_DEPTH, MAX_NODES, MAX_SPAN, MAX_START, safe_href, step};
use crate::schema::FieldKind;

/// The most HTML one body may hold; a longer one is kept whole.
pub const MAX_HTML: usize = 2 << 20;
/// How deep elements may nest in the parsed body. Rich text nests at most `MAX_DEPTH`.
const DOM_DEPTH: usize = 64;
/// How many attributes one element may carry.
const MAX_ATTRS: usize = 64;
/// How many nodes the parsed body may hold: a few for each node the output may hold.
const DOM_NODES: usize = 4 * MAX_NODES;
/// Calls into the arena allowed for each byte of input, past a fixed allowance.
const WORK_PER_BYTE: usize = 64;
const WORK_BASE: usize = 1 << 20;
/// How much input goes to the parser between checks of the limits.
const CHUNK: usize = 4 << 10;
/// How many attachment IDs one `[gallery]` may name.
pub(super) const GALLERY_IDS: usize = 1_000;

/// An image in a body, for the import to match with a file it brought in (S9): the
/// `src`, `alt` and `class` of an `<img>`, or an attachment ID from a `[gallery]`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ImgRef<'a> {
    pub src: &'a str,
    pub alt: Option<&'a str>,
    pub class: Option<&'a str>,
    pub id: Option<u64>,
}

/// What a conversion needs to know beyond the HTML.
pub struct HtmlCtx<'a> {
    /// The rich text field the body is for.
    pub kind: &'a FieldKind,
    /// The file an image is, as a document in an upload collection; `None` keeps the
    /// image as an `html` block.
    pub images: &'a dyn Fn(&ImgRef) -> Option<LinkRef>,
    /// The document a link's `href` points at, when it's one of the site's own pages.
    pub internal: &'a dyn Fn(&str) -> Option<LinkRef>,
}

/// What a conversion couldn't carry over, counted by kind. The kinds:
///
/// - `unsafe-link`: a link or embed URL no browser should follow, dropped.
/// - `style`, `class`, `attribute`: attributes dropped from elements that became nodes.
/// - `unwrapped:<tag>`: an element whose content stayed without it (`span`, `div`, ...).
/// - `element:<tag>`: an element with no node, kept as markup (`iframe`, `img`, `svg`).
/// - `feature:<name>`: something the field doesn't allow, fallen back (`feature:table`).
/// - `shortcode:<name>`: a shortcode left as text; `gallery-image`, a gallery's
///   attachment that wasn't brought in or isn't in the gallery's collection.
/// - `image-link`: a link around an image, lost with it.
/// - `table-shape`: a table rich text can't hold (ragged rows), kept as markup.
/// - `too-deep`: content nested past rich text's depth, kept as markup.
/// - `no-html-block`: markup kept as a code block or text, the field having no `html`
///   block.
/// - `comment`: an HTML comment, dropped; `more`, WordPress's `<!--more-->` marker.
/// - `too-large`: the body, past a limit, kept whole; `invalid`, the body kept whole as
///   the conversion made something that wouldn't validate (a bug, if ever seen).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Losses(BTreeMap<String, u64>);

impl Losses {
    pub fn add(&mut self, kind: &str, n: u64) {
        if n > 0 {
            *self.0.entry(kind.to_owned()).or_default() += n;
        }
    }

    /// Takes back `n` of `kind`, added before and no longer lost.
    pub(super) fn take_back(&mut self, kind: &str, n: u64) {
        if let Some(have) = self.0.get_mut(kind) {
            *have = have.saturating_sub(n);
            if *have == 0 {
                self.0.remove(kind);
            }
        }
    }

    pub fn merge(&mut self, other: Losses) {
        for (kind, n) in other.0 {
            self.add(&kind, n);
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, u64)> {
        self.0.iter().map(|(k, n)| (k.as_str(), *n))
    }

    /// How many of `kind` were lost.
    pub fn get(&self, kind: &str) -> u64 {
        self.0.get(kind).copied().unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// `html`, a post body, as a rich text value for `ctx.kind`, and what didn't carry over.
pub fn from_html(html: &str, ctx: &HtmlCtx) -> (Value, Losses) {
    convert(html, ctx, None)
}

/// Markup the block editor wrote for a block (S6), and what of it the block's own
/// attributes explain, so S6 counts it from them rather than S5 from the markup.
#[derive(Clone, Copy, Default)]
pub(super) struct BlockMarkup<'a> {
    /// The block's `className`.
    pub class_name: &'a str,
    /// The markup opens the block: its first element is the block's outer element.
    pub opens: bool,
    /// The block's attributes carry the style written on its outer element.
    pub styled: bool,
    /// The block has an `anchor`, written as its outer element's `id`.
    pub anchor: bool,
}

/// `from_html` for markup the block editor wrote for a block (S6). On the block's outer
/// element, the classes the editor generates (`wp-block-*`, `has-*`, `is-*`, `align*`,
/// ...) and the block's `className` aren't losses, nor its style and `id` when the
/// attributes explain them; inside it, only the editor's own element classes
/// (`wp-block-*`, `wp-image-*`, `wp-element-*`, `has-inline-color`) are skipped. The
/// `rel` the editor adds to a link opening in a new tab isn't a loss either. Anything an
/// author wrote still is.
pub(super) fn from_block_html(html: &str, ctx: &HtmlCtx, block: BlockMarkup) -> (Value, Losses) {
    convert(html, ctx, Some(block))
}

/// Whether `token` is a class the editor writes inside a block, on its own elements.
fn editor_class(token: &str) -> bool {
    ["wp-block-", "wp-image-", "wp-element-"]
        .iter()
        .any(|p| token.starts_with(p))
        || matches!(token, "has-inline-color" | "has-fixed-layout")
}

/// Whether a `class` attribute of `value` is all the editor's, for the block `b`: on the
/// block's outer element, or on one of the editor's own elements inside it (one whose
/// class names the block, `wp-block-button__link`), the classes it writes for the
/// block's attributes; on any other element, only its element classes.
fn editors_classes(value: &str, b: &BlockMarkup, outer: bool) -> bool {
    let editors = outer
        || value
            .split_ascii_whitespace()
            .any(|c| c.starts_with("wp-block-"));
    value.split_ascii_whitespace().all(|c| match editors {
        true => generated_class(c, b.class_name),
        false => editor_class(c),
    })
}

/// Whether `token` is a class the block editor writes on a block's outer element for
/// its attributes.
fn generated_class(token: &str, class_name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "wp-",
        "has-",
        "is-",
        "align",
        "size-",
        "columns-",
        "are-",
        "blocks-gallery-",
        "items-justified-",
    ];
    PREFIXES.iter().any(|p| token.starts_with(p))
        || class_name.split_ascii_whitespace().any(|c| c == token)
}

/// `url` with the characters that could end an attribute or start a tag where it's
/// written percent-encoded, as a URL may always carry them.
pub(super) fn encode_quotes(url: &str) -> Cow<'_, str> {
    if !url.contains(['"', '\'', '<', '>', '`']) {
        return Cow::Borrowed(url);
    }
    let mut out = String::with_capacity(url.len() + 8);
    for c in url.chars() {
        match c {
            '"' => out.push_str("%22"),
            '\'' => out.push_str("%27"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '`' => out.push_str("%60"),
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

fn convert(html: &str, ctx: &HtmlCtx, block: Option<BlockMarkup>) -> (Value, Losses) {
    if html.len() > MAX_HTML {
        return whole(html, ctx, "too-large");
    }
    // Postgres can't store U+0000, and WordPress reads CR LF as one line end.
    let src = html
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\0', "\u{fffd}");
    let mut losses = Losses::default();
    let src = shortcodes(&src, &mut losses);
    // Shortcodes grow a little as elements, and their escaping more: the cap holds after.
    if src.len() > MAX_HTML {
        return whole(html, ctx, "too-large");
    }
    let Some(dom) = parse(&src) else {
        return whole(html, ctx, "too-large");
    };
    let mut conv = Conv {
        ctx,
        raw_as: raw_as(ctx.kind),
        losses,
        nodes: 0,
        block,
        wrapper_seen: false,
        in_wrapper: false,
    };
    let body = dom.root().children().find(
        |n| matches!(n.value(), DNode::Element { name, .. } if name.local == local_name!("html")),
    );
    let content = match body {
        Some(body) => conv.blocks(body, 1),
        None => Vec::new(),
    };
    if conv.nodes > MAX_NODES {
        return whole(html, ctx, "too-large");
    }
    let mut doc = json!({"type": "doc", "content": content});
    super::lower_schemes(&mut doc);
    // The guard for a shape this file gets wrong: the body stays whole, not refused.
    if super::validate(&doc, ctx.kind, "body").is_err() {
        return whole(html, ctx, "invalid");
    }
    (doc, conv.losses)
}

/// The whole of `html` as one raw node, lost as `kind`.
pub(super) fn whole(html: &str, ctx: &HtmlCtx, kind: &str) -> (Value, Losses) {
    let mut losses = Losses::default();
    losses.add(kind, 1);
    let text = html.replace('\0', "\u{fffd}");
    for how in [raw_as(ctx.kind), RawAs::Text] {
        if text.is_empty() {
            break;
        }
        let doc = json!({"type": "doc", "content": [raw_node(how, text.clone())]});
        if super::validate(&doc, ctx.kind, "body").is_ok() {
            return (doc, losses);
        }
    }
    (json!({"type": "doc", "content": []}), losses)
}

/// How markup with no node is kept: an `html` block when the field offers one, else a
/// code block, else the markup as text. Both stand-ins show it, never run it.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum RawAs {
    Block,
    Code,
    Text,
}

pub(super) fn allows(kind: &FieldKind, f: Feature) -> bool {
    match kind {
        FieldKind::RichText { features, .. } => features.as_ref().is_none_or(|fs| fs.contains(&f)),
        _ => false,
    }
}

pub(super) fn raw_as(kind: &FieldKind) -> RawAs {
    let html_block = kind
        .block("html")
        .is_some_and(|b| b.fields.iter().any(|f| f.name == "code"));
    if html_block && allows(kind, Feature::Block) {
        RawAs::Block
    } else if allows(kind, Feature::CodeBlock) {
        RawAs::Code
    } else {
        RawAs::Text
    }
}

pub(super) fn raw_node(how: RawAs, markup: String) -> Value {
    match how {
        RawAs::Block => {
            json!({"type": "block", "attrs": {"blockType": "html", "fields": {"code": markup}}})
        }
        RawAs::Code => json!({"type": "codeBlock", "attrs": {"language": "html"},
            "content": [{"type": "text", "text": markup}]}),
        RawAs::Text => json!({"type": "paragraph", "content": [{"type": "text", "text": markup}]}),
    }
}

// ---------------------------------------------------------------------------------------
// Shortcodes

/// `src` with `[caption]`, `[gallery]` and `[embed]` turned into `tcy-*` elements the
/// conversion knows, each holding its shortcode's text to fall back on; every other
/// shortcode stays as text and is counted by name. One pass: each search for a closing
/// tag or bracket either finds the one the pass then steps over, or is remembered as
/// finding none.
fn shortcodes<'s>(src: &'s str, losses: &mut Losses) -> Cow<'s, str> {
    if !src.contains('[') {
        return Cow::Borrowed(src);
    }
    let mut out = String::with_capacity(src.len());
    let mut bracket: Option<Option<usize>> = None; // the next `]` at or after `i`
    let mut closes: BTreeMap<&str, Option<usize>> = BTreeMap::new(); // the last of each
    let mut i = 0;
    let mut copied = 0;
    while let Some(at) = src[i..].find('[').map(|p| p + i) {
        step();
        i = at + 1;
        // `[[name]]` is WordPress's escape for a literal shortcode, shown as `[name]`.
        let escaped = src[i..].starts_with('[');
        if escaped {
            i += 1;
        }
        let name_len = src[i..]
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
            .count();
        let name = &src[i..i + name_len];
        let after = src[i + name_len..].chars().next();
        if !name.starts_with(|c: char| c.is_ascii_alphabetic())
            || !matches!(after, Some(' ' | '\t' | '\n' | ']' | '/'))
        {
            continue;
        }
        let next = match bracket {
            Some(Some(b)) if b >= i => Some(b),
            Some(None) => None,
            _ => src[i..].find(']').map(|p| p + i),
        };
        bracket = Some(next);
        let Some(open_end) = next else { continue };
        if escaped {
            if src[open_end + 1..].starts_with(']') {
                out.push_str(&src[copied..at]);
                out.push_str(&src[at + 1..=open_end]);
                copied = open_end + 2;
                i = copied;
            }
            continue;
        }
        let open = &src[at..=open_end];
        let closing = |name: &str, closes: &mut BTreeMap<&str, Option<usize>>| {
            let tag = match name {
                "caption" => "[/caption]",
                "wp_caption" => "[/wp_caption]",
                _ => "[/embed]",
            };
            let last = *closes.entry(tag).or_insert_with(|| src.rfind(tag));
            last.filter(|&l| l > open_end)
                .and_then(|_| src[open_end..].find(tag).map(|p| (p + open_end, tag.len())))
        };
        let element = match name {
            "caption" | "wp_caption" => closing(name, &mut closes).map(|(c, len)| {
                // Shortcodes inside it are read too, once: it can't hold a whole caption.
                let inner = shortcodes(&src[open_end + 1..c], losses);
                (format!("<tcy-caption>{inner}</tcy-caption>"), c + len)
            }),
            "gallery" => {
                let ids = shortcode_attr(open, "ids").unwrap_or_default();
                Some((
                    format!(
                        "<tcy-gallery ids=\"{}\">{open}</tcy-gallery>",
                        esc_attr(ids)
                    ),
                    open_end + 1,
                ))
            }
            "embed" => closing(name, &mut closes).map(|(c, len)| {
                let url = src[open_end + 1..c].trim();
                let text = &src[at..c + len];
                (
                    format!("<tcy-embed url=\"{}\">{text}</tcy-embed>", esc_attr(url)),
                    c + len,
                )
            }),
            _ => None,
        };
        match element {
            Some((markup, end)) => {
                out.push_str(&src[copied..at]);
                out.push_str(&markup);
                copied = end;
                i = end;
            }
            None => losses.add(&format!("shortcode:{name}"), 1),
        }
    }
    out.push_str(&src[copied..]);
    Cow::Owned(out)
}

/// The value of `name` in a shortcode's opening tag, quoted or not.
fn shortcode_attr<'t>(open: &'t str, name: &str) -> Option<&'t str> {
    let mut rest = open;
    while let Some(p) = rest.find(name) {
        let before = rest[..p].chars().next_back();
        let tail = rest[p + name.len()..].trim_start();
        rest = &rest[p + name.len()..];
        if !before.is_some_and(char::is_whitespace) {
            continue;
        }
        let Some(value) = tail.strip_prefix('=').map(str::trim_start) else {
            continue;
        };
        let quote = value.chars().next()?;
        return Some(match quote {
            '"' | '\'' => value[1..].split(quote).next().unwrap_or(""),
            _ => value
                .split(|c: char| c.is_whitespace() || c == ']')
                .next()
                .unwrap_or(""),
        });
    }
    None
}

fn esc_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
}

// ---------------------------------------------------------------------------------------
// Parsing

#[derive(Debug)]
enum DNode {
    Doc,
    Element {
        name: QualName,
        attrs: Vec<Attribute>,
    },
    Text(StrTendril),
    Comment(StrTendril),
    Other,
}

static NO_NAME: LazyLock<QualName> = LazyLock::new(|| QualName::new(None, ns!(), local_name!("")));

/// html5ever's tree, kept in an arena, with the limits the module comment gives.
struct Sink {
    tree: RefCell<Tree<DNode>>,
    work: Cell<usize>,
    most_work: usize,
    nodes: Cell<usize>,
    over: Cell<bool>,
}

impl Sink {
    fn tick(&self, n: usize) {
        self.work.set(self.work.get() + n);
        if self.work.get() > self.most_work {
            self.over.set(true);
        }
    }

    /// Notes that something now sits inside `parent`: past `DOM_DEPTH`, the parse is over.
    fn placed_in(&self, parent: NodeId) {
        let tree = self.tree.borrow();
        let Some(node) = tree.get(parent) else { return };
        let depth = node.ancestors().take(DOM_DEPTH + 1).count();
        self.tick(depth);
        if depth >= DOM_DEPTH || self.nodes.get() > DOM_NODES {
            self.over.set(true);
        }
    }

    fn orphan(&self, node: DNode) -> NodeId {
        self.tick(1);
        self.nodes.set(self.nodes.get() + 1);
        self.tree.borrow_mut().orphan(node).id()
    }
}

/// Adds `text` after the last child of `parent`, joining a text node already there.
/// Whether that made a node.
fn append_text(tree: &mut Tree<DNode>, parent: NodeId, text: StrTendril) -> bool {
    let Some(mut parent) = tree.get_mut(parent) else {
        return false;
    };
    if let Some(mut last) = parent.last_child()
        && let DNode::Text(t) = last.value()
    {
        t.push_tendril(&text);
        return false;
    }
    parent.append(DNode::Text(text));
    true
}

impl TreeSink for Sink {
    type Handle = NodeId;
    type Output = Self;
    type ElemName<'a> = Ref<'a, QualName>;

    fn finish(self) -> Self {
        self
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> NodeId {
        self.tree.borrow().root().id()
    }

    fn elem_name<'a>(&'a self, target: &'a NodeId) -> Ref<'a, QualName> {
        self.tick(1);
        Ref::map(self.tree.borrow(), |t| {
            match t.get(*target).map(|n| n.value()) {
                Some(DNode::Element { name, .. }) => name,
                _ => &NO_NAME,
            }
        })
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, _: ElementFlags) -> NodeId {
        if attrs.len() > MAX_ATTRS {
            self.over.set(true);
        }
        let template = name.ns == ns!(html) && name.local == local_name!("template");
        let id = self.orphan(DNode::Element { name, attrs });
        if template {
            // The template's contents: a child of its own, as the serializer expects.
            if let Some(mut n) = self.tree.borrow_mut().get_mut(id) {
                n.append(DNode::Other);
            }
        }
        id
    }

    fn create_comment(&self, text: StrTendril) -> NodeId {
        self.orphan(DNode::Comment(text))
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> NodeId {
        self.orphan(DNode::Other)
    }

    fn append(&self, parent: &NodeId, child: NodeOrText<NodeId>) {
        self.placed_in(*parent);
        let mut tree = self.tree.borrow_mut();
        match child {
            NodeOrText::AppendNode(id) => {
                if let Some(mut p) = tree.get_mut(*parent) {
                    p.append_id(id);
                }
            }
            NodeOrText::AppendText(text) => {
                if append_text(&mut tree, *parent, text) {
                    self.nodes.set(self.nodes.get() + 1);
                }
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &NodeId,
        prev_element: &NodeId,
        child: NodeOrText<NodeId>,
    ) {
        let has_parent = self
            .tree
            .borrow()
            .get(*element)
            .is_some_and(|n| n.parent().is_some());
        match has_parent {
            true => self.append_before_sibling(element, child),
            false => self.append(prev_element, child),
        }
    }

    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}

    fn get_template_contents(&self, target: &NodeId) -> NodeId {
        let tree = self.tree.borrow();
        let node = tree.get(*target);
        node.and_then(|n| n.first_child())
            .map_or(*target, |c| c.id())
    }

    fn same_node(&self, x: &NodeId, y: &NodeId) -> bool {
        self.tick(1);
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &NodeId, new_node: NodeOrText<NodeId>) {
        let parent = self
            .tree
            .borrow()
            .get(*sibling)
            .and_then(|s| s.parent())
            .map(|p| p.id());
        let Some(parent) = parent else { return };
        self.placed_in(parent);
        let mut tree = self.tree.borrow_mut();
        match new_node {
            NodeOrText::AppendNode(id) => {
                if let Some(mut n) = tree.get_mut(id) {
                    n.detach();
                }
                if let Some(mut s) = tree.get_mut(*sibling) {
                    s.insert_id_before(id);
                }
            }
            NodeOrText::AppendText(text) => {
                let Some(mut s) = tree.get_mut(*sibling) else {
                    return;
                };
                if let Some(mut prev) = s.prev_sibling()
                    && let DNode::Text(t) = prev.value()
                {
                    t.push_tendril(&text);
                    return;
                }
                s.insert_before(DNode::Text(text));
                self.nodes.set(self.nodes.get() + 1);
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &NodeId, attrs: Vec<Attribute>) {
        let mut tree = self.tree.borrow_mut();
        let Some(mut node) = tree.get_mut(*target) else {
            return;
        };
        if let DNode::Element { attrs: have, .. } = node.value() {
            for a in attrs {
                self.tick(have.len());
                if !have.iter().any(|h| h.name == a.name) {
                    have.push(a);
                }
            }
            if have.len() > MAX_ATTRS {
                self.over.set(true);
            }
        }
    }

    fn remove_from_parent(&self, target: &NodeId) {
        if let Some(mut n) = self.tree.borrow_mut().get_mut(*target) {
            n.detach();
        }
    }

    fn reparent_children(&self, node: &NodeId, new_parent: &NodeId) {
        self.placed_in(*new_parent);
        if let Some(mut p) = self.tree.borrow_mut().get_mut(*new_parent) {
            p.reparent_from_id_append(*node);
        }
    }

    fn allow_declarative_shadow_roots(&self, _intended_parent: &NodeId) -> bool {
        false
    }
}

/// The most attributes any tag in `src` may carry, or something past `MAX_ATTRS` once a
/// tag is. The tokenizer checks each new attribute against the tag's others, the square
/// of their number, all inside one tag and before the arena sees any, end tags included.
/// So they're counted first, following the tokenizer's tag states.
///
/// A scan starts at every `<` before a letter, as the tokenizer may be in a comment or a
/// script there, or in a tag that scan thinks is a quoted value: each tag the tokenizer
/// reads is scanned from its own `<`. Scans meet in `seen`, which keeps the count each
/// position and state was reached with; a scan stops where another got at least as far,
/// as from there it counts what that one counts. So no byte is scanned more than once per
/// state and count, and the answer is never less than a tag's true count.
pub(super) fn max_attrs(src: &str) -> usize {
    #[derive(Clone, Copy, PartialEq)]
    enum S {
        Name,
        Before,
        Attr,
        After,
        Value,
        Double,
        Single,
        Unquoted,
        AfterQuoted,
        Slash,
    }
    const STATES: usize = 10;
    let b = src.as_bytes();
    let ws = |c: u8| matches!(c, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r');
    let mut seen: Vec<u8> = Vec::new();
    let mut most = 0;
    let mut from = 0;
    // Not counted in steps: each (position, state, count) is visited once, as `find` is.
    while let Some(p) = b[from..].iter().position(|&c| c == b'<') {
        let lt = from + p;
        from = lt + 1;
        let mut i = lt + 1 + usize::from(b.get(lt + 1) == Some(&b'/'));
        if !b.get(i).is_some_and(u8::is_ascii_alphabetic) {
            continue;
        }
        if seen.is_empty() {
            seen = vec![0; (b.len() + 1) * STATES];
        }
        let (mut s, mut n) = (S::Name, 0usize);
        while i < b.len() {
            let slot = &mut seen[i * STATES + s as usize];
            if usize::from(*slot) > n {
                break;
            }
            *slot = u8::try_from(n + 1).unwrap_or(u8::MAX);
            let c = b[i];
            i += 1;
            let mut start = || {
                n += 1;
                S::Attr
            };
            s = match s {
                _ if c == b'>' && !matches!(s, S::Double | S::Single) => break,
                S::Name => match c {
                    b'/' => S::Slash,
                    c if ws(c) => S::Before,
                    _ => S::Name,
                },
                S::Before => match c {
                    c if ws(c) => S::Before,
                    b'/' => S::Slash,
                    _ => start(),
                },
                S::Attr => match c {
                    b'=' => S::Value,
                    b'/' => S::Slash,
                    c if ws(c) => S::After,
                    _ => S::Attr,
                },
                S::After => match c {
                    c if ws(c) => S::After,
                    b'/' => S::Slash,
                    b'=' => S::Value,
                    _ => start(),
                },
                S::Value => match c {
                    c if ws(c) => S::Value,
                    b'"' => S::Double,
                    b'\'' => S::Single,
                    _ => S::Unquoted,
                },
                S::Double | S::Single => {
                    let q = if s == S::Double { b'"' } else { b'\'' };
                    i = b[i - 1..]
                        .iter()
                        .position(|&x| x == q)
                        .map_or(b.len(), |e| i + e);
                    S::AfterQuoted
                }
                S::Unquoted => match c {
                    c if ws(c) => S::Before,
                    _ => S::Unquoted,
                },
                S::AfterQuoted => match c {
                    c if ws(c) => S::Before,
                    b'/' => S::Slash,
                    _ => start(),
                },
                // A slash not before `>` is read again as the space between attributes.
                S::Slash => {
                    i -= 1;
                    S::Before
                }
            };
            if n > MAX_ATTRS {
                return n;
            }
        }
        most = most.max(n);
    }
    most
}

/// `src` parsed as the inside of a `<body>`, or `None` past a limit.
fn parse(src: &str) -> Option<Tree<DNode>> {
    if max_attrs(src) > MAX_ATTRS {
        return None;
    }
    let sink = Sink {
        tree: RefCell::new(Tree::new(DNode::Doc)),
        work: Cell::new(0),
        most_work: WORK_BASE + WORK_PER_BYTE * src.len(),
        nodes: Cell::new(0),
        over: Cell::new(false),
    };
    let body = QualName::new(None, ns!(html), local_name!("body"));
    let mut parser =
        html5ever::driver::parse_fragment(sink, Default::default(), body, vec![], false);
    let mut rest = src;
    while !rest.is_empty() {
        step();
        let mut cut = rest.len().min(CHUNK);
        while !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        parser.process(StrTendril::from_slice(&rest[..cut]));
        rest = &rest[cut..];
        if parser.tokenizer.sink.sink.over.get() {
            return None;
        }
    }
    let sink = parser.finish();
    if sink.over.get() {
        return None;
    }
    let tree = sink.tree.into_inner();
    // The builder moves whole subtrees, so depth is checked again on the finished tree.
    let mut depth = 0usize;
    for edge in tree.root().traverse() {
        match edge {
            Edge::Open(_) => {
                step();
                depth += 1;
            }
            Edge::Close(_) => depth -= 1,
        }
        if depth > DOM_DEPTH + 2 {
            return None;
        }
    }
    Some(tree)
}

/// The most attributes an element of the parsed `src` carries, but for `html` and
/// `body`, which gather those of every tag of their name; `None` past a limit.
#[cfg(test)]
pub(super) fn parsed_max_attrs(src: &str) -> Option<usize> {
    let tree = parse(src)?;
    Some(
        tree.values()
            .filter_map(|n| match n {
                DNode::Element { name, attrs } if !matches!(&*name.local, "html" | "body") => {
                    Some(attrs.len())
                }
                _ => None,
            })
            .max()
            .unwrap_or(0),
    )
}

// ---------------------------------------------------------------------------------------
// Serializing markup kept as it is

const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr", "param", "keygen",
];
const RAW_TEXT: &[&str] = &[
    "script",
    "style",
    "xmp",
    "iframe",
    "noembed",
    "noframes",
    "plaintext",
    "noscript",
];

fn qual(name: &QualName) -> Cow<'_, str> {
    match &name.prefix {
        Some(p) => Cow::Owned(format!("{p}:{}", name.local)),
        None => Cow::Borrowed(&name.local),
    }
}

/// `node` and everything in it as HTML, escaped as the HTML serializer escapes.
fn outer(node: NodeRef<DNode>) -> String {
    let mut out = String::new();
    for edge in node.traverse() {
        step();
        match edge {
            Edge::Open(n) => match n.value() {
                DNode::Element { name, attrs } => {
                    out.push('<');
                    out.push_str(&qual(name));
                    for a in attrs {
                        out.push(' ');
                        out.push_str(&qual(&a.name));
                        out.push_str("=\"");
                        for c in a.value.chars() {
                            match c {
                                '&' => out.push_str("&amp;"),
                                '"' => out.push_str("&quot;"),
                                '\u{a0}' => out.push_str("&nbsp;"),
                                c => out.push(c),
                            }
                        }
                        out.push('"');
                    }
                    out.push('>');
                }
                DNode::Text(t) => {
                    let raw = n.parent().is_some_and(|p| {
                        matches!(p.value(), DNode::Element { name, .. }
                            if name.ns == ns!(html) && RAW_TEXT.contains(&&*name.local))
                    });
                    match raw {
                        true => out.push_str(t),
                        false => {
                            for c in t.chars() {
                                match c {
                                    '&' => out.push_str("&amp;"),
                                    '<' => out.push_str("&lt;"),
                                    '>' => out.push_str("&gt;"),
                                    '\u{a0}' => out.push_str("&nbsp;"),
                                    c => out.push(c),
                                }
                            }
                        }
                    }
                }
                DNode::Comment(c) => {
                    out.push_str("<!--");
                    out.push_str(c);
                    out.push_str("-->");
                }
                DNode::Doc | DNode::Other => {}
            },
            Edge::Close(n) => {
                if let DNode::Element { name, .. } = n.value()
                    && !(name.ns == ns!(html) && VOID.contains(&&*name.local))
                {
                    out.push_str("</");
                    out.push_str(&qual(name));
                    out.push('>');
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------
// Converting

fn attr<'t>(attrs: &'t [Attribute], name: &str) -> Option<&'t str> {
    attrs
        .iter()
        .find(|a| a.name.ns == ns!() && &*a.name.local == name)
        .map(|a| &*a.value)
}

/// Elements with a node or a mark of their own.
const MAPPED: &[&str] = &[
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "br",
    "strong",
    "b",
    "em",
    "i",
    "u",
    "s",
    "del",
    "strike",
    "sub",
    "sup",
    "code",
    "kbd",
    "samp",
    "a",
    "ul",
    "ol",
    "blockquote",
    "hr",
    "pre",
    "table",
    "img",
];

/// Elements whose content stays but whose own meaning goes: inline ones join the text
/// around them, the rest stand on their own lines.
const INLINE_UNWRAP: &[&str] = &[
    "span", "font", "mark", "abbr", "acronym", "bdi", "bdo", "big", "cite", "data", "dfn", "ins",
    "q", "small", "time", "tt", "var", "nobr", "label",
];
const BLOCK_UNWRAP: &[&str] = &[
    "div",
    "section",
    "article",
    "header",
    "footer",
    "main",
    "aside",
    "nav",
    "figure",
    "figcaption",
    "center",
    "address",
    "hgroup",
    "li",
    "tcy-caption",
];

/// oEmbed providers WordPress embeds from a bare URL, by host, and the name stored.
const PROVIDERS: &[(&str, &str)] = &[
    ("youtube.com", "youtube"),
    ("youtu.be", "youtube"),
    ("vimeo.com", "vimeo"),
    ("dailymotion.com", "dailymotion"),
    ("dai.ly", "dailymotion"),
    ("flickr.com", "flickr"),
    ("flic.kr", "flickr"),
    ("twitter.com", "twitter"),
    ("x.com", "twitter"),
    ("instagram.com", "instagram"),
    ("soundcloud.com", "soundcloud"),
    ("spotify.com", "spotify"),
    ("mixcloud.com", "mixcloud"),
    ("slideshare.net", "slideshare"),
    ("speakerdeck.com", "speakerdeck"),
    ("ted.com", "ted"),
    ("tiktok.com", "tiktok"),
    ("tumblr.com", "tumblr"),
    ("reddit.com", "reddit"),
    ("imgur.com", "imgur"),
    ("issuu.com", "issuu"),
    ("kickstarter.com", "kickstarter"),
    ("scribd.com", "scribd"),
    ("wordpress.tv", "wordpress-tv"),
    ("videopress.com", "videopress"),
    ("pocketcasts.com", "pocketcasts"),
    ("pinterest.com", "pinterest"),
];

/// An `http(s)` URL a link or an embed may hold.
/// No `"`, `'`, `<`, `>` or `` ` `` either: a URL only carries those encoded, and one
/// written unescaped by a template could end an attribute.
pub(super) fn web_url(url: &str) -> bool {
    safe_href(url)
        && !url.contains(['"', '\'', '<', '>', '`'])
        && ["http://", "https://"].iter().any(|p| {
            url.get(..p.len())
                .is_some_and(|h| h.eq_ignore_ascii_case(p))
        })
}

/// The provider WordPress would embed `url` from, if it would.
pub(super) fn provider(url: &str) -> Option<&'static str> {
    if !web_url(url) {
        return None;
    }
    let host = url::Url::parse(url).ok()?.host_str()?.to_ascii_lowercase();
    PROVIDERS
        .iter()
        .find(|(h, _)| host == *h || host.ends_with(&format!(".{h}")))
        .map(|(_, name)| *name)
}

/// The blocks being made for one container, and the line of inline nodes not yet put in
/// one: a paragraph, or a heading of `heading`'s level.
#[derive(Default)]
struct Flow {
    out: Vec<Value>,
    line: Vec<Value>,
    heading: Option<u64>,
    /// Line ends since the last text: one is a hard break, two a new paragraph.
    newlines: u8,
}

struct Conv<'c, 'a> {
    ctx: &'c HtmlCtx<'a>,
    raw_as: RawAs,
    losses: Losses,
    /// Nodes made so far, a little over what the output holds: past `MAX_NODES` the
    /// conversion gives up and the body is kept whole.
    nodes: usize,
    /// Markup the block editor wrote, with the block's own `className` (`from_block_html`).
    block: Option<BlockMarkup<'c>>,
    /// Whether an element has been met yet, and whether the one being read is the first:
    /// the block's outer element, whose style is the block's attributes.
    wrapper_seen: bool,
    in_wrapper: bool,
}

impl Conv<'_, '_> {
    fn allows(&self, f: Feature) -> bool {
        allows(self.ctx.kind, f)
    }

    fn lose(&mut self, kind: &str) {
        self.losses.add(kind, 1);
    }

    fn over(&self) -> bool {
        self.nodes > MAX_NODES
    }

    fn made(&mut self, n: usize) {
        self.nodes += n;
    }

    /// The blocks inside `parent`, which sit at `depth`.
    fn blocks(&mut self, parent: NodeRef<DNode>, depth: usize) -> Vec<Value> {
        let mut flow = Flow::default();
        self.children(parent, &mut flow, &mut Vec::new(), depth);
        self.flush(&mut flow);
        flow.out
    }

    /// `blocks`, with an empty paragraph when there are none: what a list item or a cell
    /// must hold.
    fn filled(&mut self, parent: NodeRef<DNode>, depth: usize) -> Vec<Value> {
        let mut blocks = self.blocks(parent, depth);
        if blocks.is_empty() {
            self.made(1);
            blocks.push(json!({"type": "paragraph"}));
        }
        blocks
    }

    fn children(
        &mut self,
        parent: NodeRef<DNode>,
        flow: &mut Flow,
        marks: &mut Vec<Value>,
        depth: usize,
    ) {
        for child in parent.children() {
            if self.over() {
                return;
            }
            self.node(child, flow, marks, depth);
        }
    }

    fn block(&mut self, flow: &mut Flow, node: Value) {
        self.flush(flow);
        self.made(1);
        flow.out.push(node);
    }

    fn raw(&mut self, flow: &mut Flow, node: NodeRef<DNode>, kind: &str) {
        self.lose(kind);
        if self.raw_as != RawAs::Block {
            self.lose("no-html-block");
        }
        let markup = outer(node);
        self.made(2);
        let raw = raw_node(self.raw_as, markup);
        self.block(flow, raw);
    }

    /// Counts `n` when it's a comment, which the table or list it sits in drops.
    fn lose_comment(&mut self, n: NodeRef<DNode>) {
        if let DNode::Comment(_) = n.value() {
            self.node(n, &mut Flow::default(), &mut Vec::new(), 0);
        }
    }

    fn node(&mut self, n: NodeRef<DNode>, flow: &mut Flow, marks: &mut Vec<Value>, depth: usize) {
        step();
        let (name, attrs) = match n.value() {
            DNode::Text(t) => return self.text(t, flow, marks),
            // WordPress's excerpt marker, `<!--more-->`, is told apart for the import.
            DNode::Comment(c) => {
                return self.lose(match c.trim_start().starts_with("more") {
                    true => "more",
                    false => "comment",
                });
            }
            DNode::Element { name, attrs } => (name, attrs.as_slice()),
            DNode::Doc | DNode::Other => return,
        };
        if name.ns != ns!(html) {
            return self.raw(flow, n, &format!("element:{}", name.local));
        }
        let tag = &*name.local;
        // Markup kept as it is keeps its attributes; `img` and `code` classes are read.
        let known =
            MAPPED.contains(&tag) || INLINE_UNWRAP.contains(&tag) || BLOCK_UNWRAP.contains(&tag);
        // A table counts its own once it's sure to be one; an image is S9's to judge.
        if known && !matches!(tag, "img" | "table") {
            let read: &[&str] = match tag {
                "a" => &["href", "target"],
                "ol" => &["start"],
                "code" => &["class"],
                _ => &[],
            };
            self.in_wrapper = self.block.is_some_and(|b| b.opens) && !self.wrapper_seen;
            self.dropped(attrs, read);
            self.in_wrapper = false;
        }
        self.wrapper_seen = true;
        match tag {
            "p" => {
                self.flush(flow);
                self.children(n, flow, marks, depth);
                self.flush(flow);
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush(flow);
                let outer = flow.heading;
                match self.allows(Feature::Heading) {
                    true => flow.heading = Some(u64::from(tag.as_bytes()[1] - b'0')),
                    false => self.lose("feature:heading"),
                }
                self.children(n, flow, marks, depth);
                self.flush(flow);
                flow.heading = outer;
            }
            "br" => self.hard_break(flow),
            "strong" | "b" | "em" | "i" | "u" | "s" | "del" | "strike" | "sub" | "sup" | "code"
            | "kbd" | "samp" => {
                let (mark, feature) = match tag {
                    "strong" | "b" => ("bold", Feature::Bold),
                    "em" | "i" => ("italic", Feature::Italic),
                    "u" => ("underline", Feature::Underline),
                    "s" | "del" | "strike" => ("strike", Feature::Strike),
                    "sub" => ("subscript", Feature::Subscript),
                    "sup" => ("superscript", Feature::Superscript),
                    _ => ("code", Feature::Code),
                };
                self.marked(n, flow, marks, depth, json!({"type": mark}), feature);
            }
            "a" => match self.link(attrs) {
                Some(mark) => self.marked(n, flow, marks, depth, mark, Feature::Link),
                None => self.children(n, flow, marks, depth),
            },
            "ul" | "ol" => self.list(n, flow, depth, tag == "ol"),
            "blockquote" => {
                if !self.allows(Feature::Blockquote) {
                    self.lose("feature:blockquote");
                    self.flush(flow);
                    self.children(n, flow, &mut Vec::new(), depth);
                    return self.flush(flow);
                }
                if depth + 2 > MAX_DEPTH {
                    return self.raw(flow, n, "too-deep");
                }
                let content = self.blocks(n, depth + 1);
                if !content.is_empty() {
                    self.block(flow, json!({"type": "blockquote", "content": content}));
                }
            }
            "hr" => match self.allows(Feature::HorizontalRule) {
                true => self.block(flow, json!({"type": "horizontalRule"})),
                false => self.lose("feature:horizontalRule"),
            },
            "pre" => self.pre(n, flow),
            "table" => self.table(n, flow, depth),
            "img" => self.image(n, attrs, flow, marks),
            "tcy-gallery" => self.gallery(n, attrs, flow, marks, depth),
            "tcy-embed" => {
                let url = encode_quotes(attr(attrs, "url").unwrap_or("").trim());
                let url = &*url;
                if !self.embed(flow, url) {
                    self.lose(match web_url(url) {
                        true => "shortcode:embed",
                        false => "unsafe-link",
                    });
                    self.children(n, flow, marks, depth);
                }
            }
            "wbr" => {}
            t if INLINE_UNWRAP.contains(&t) => {
                self.lose(&format!("unwrapped:{t}"));
                self.children(n, flow, marks, depth);
            }
            t if BLOCK_UNWRAP.contains(&t) => {
                if t != "tcy-caption" {
                    self.lose(&format!("unwrapped:{t}"));
                }
                self.flush(flow);
                self.children(n, flow, marks, depth);
                self.flush(flow);
            }
            t => self.raw(flow, n, &format!("element:{t}")),
        }
    }

    /// Counts what an element carries that the conversion drops: `style`, `class`, and
    /// as `attribute` anything else it doesn't `read`.
    fn dropped(&mut self, attrs: &[Attribute], read: &[&str]) {
        for a in attrs {
            match (&*a.name.local, self.block) {
                (name, _) if read.contains(&name) => {}
                ("style", Some(b)) if self.in_wrapper && b.styled => {}
                ("style", _) => self.lose("style"),
                ("id", Some(b)) if self.in_wrapper && b.anchor => {}
                ("class", Some(b)) if editors_classes(&a.value, &b, self.in_wrapper) => {}
                ("class", _) => self.lose("class"),
                ("rel", Some(_))
                    if a.value
                        .split_ascii_whitespace()
                        .all(|r| matches!(r, "noopener" | "noreferrer")) => {}
                _ => self.lose("attribute"),
            }
        }
    }

    /// `n`'s content under `mark` too, when the field has `feature` and the mark isn't on
    /// already.
    fn marked(
        &mut self,
        n: NodeRef<DNode>,
        flow: &mut Flow,
        marks: &mut Vec<Value>,
        depth: usize,
        mark: Value,
        feature: Feature,
    ) {
        let on = marks.iter().any(|m| m["type"] == mark["type"]);
        if !self.allows(feature) {
            self.lose(&format!("feature:{}", mark["type"].as_str().unwrap_or("")));
        }
        let push = self.allows(feature) && !on;
        if push {
            marks.push(mark);
        }
        self.children(n, flow, marks, depth);
        if push {
            marks.pop();
        }
    }

    /// The link mark for an `<a>`: a `doc` link to one of the site's pages, else a safe
    /// `href`; `None` for an anchor without one, or an `href` that isn't safe (counted).
    fn link(&mut self, attrs: &[Attribute]) -> Option<Value> {
        let href = attr(attrs, "href")?.trim_matches(|c: char| c.is_ascii_whitespace());
        if href.is_empty() {
            return None;
        }
        // The site's own pages are found by the href as written, then it's encoded.
        let internal = (self.ctx.internal)(href);
        let href = &*encode_quotes(href);
        let mut link = Map::new();
        let FieldKind::RichText { relation_to, .. } = self.ctx.kind else {
            return None;
        };
        match internal {
            Some(LinkRef::Doc { collection, id }) if relation_to.contains(&collection) => {
                link.insert(
                    "doc".into(),
                    json!({"relationTo": collection, "value": id.to_string()}),
                );
            }
            // One of the site's pages, which this field can't link to: the old URL stays.
            Some(LinkRef::Doc { .. }) if safe_href(href) => {
                self.lose("internal-link");
                link.insert("href".into(), href.into());
            }
            _ if safe_href(href) => {
                link.insert("href".into(), href.into());
            }
            _ => {
                self.lose("unsafe-link");
                return None;
            }
        }
        if attr(attrs, "target").is_some_and(|t| t.eq_ignore_ascii_case("_blank")) {
            link.insert("newTab".into(), true.into());
        }
        Some(json!({"type": "link", "attrs": link}))
    }

    /// Text outside `<pre>`: a line end is a hard break, a blank line a new paragraph,
    /// and runs of spaces are one space, as WordPress shows them.
    fn text(&mut self, t: &str, flow: &mut Flow, marks: &[Value]) {
        for (i, line) in t.split('\n').enumerate() {
            step();
            if self.over() {
                return;
            }
            if i > 0 {
                flow.newlines = flow.newlines.saturating_add(1);
            }
            if line.trim().is_empty() {
                if flow.newlines == 0 && !line.is_empty() {
                    self.push_text(flow, " ", marks, true);
                }
                continue;
            }
            match flow.newlines {
                0 => {}
                1 => {
                    let after_break = flow.line.last().is_some_and(|n| n["type"] == "hardBreak");
                    if !flow.line.is_empty() && !after_break {
                        self.hard_break(flow);
                    }
                }
                _ => self.flush(flow),
            }
            flow.newlines = 0;
            self.push_text(flow, line, marks, true);
        }
    }

    fn push_text(&mut self, flow: &mut Flow, s: &str, marks: &[Value], collapse: bool) {
        let s: Cow<str> = match collapse {
            true => {
                let mut out = String::with_capacity(s.len());
                let mut space = false;
                for c in s.chars() {
                    match c {
                        ' ' | '\t' | '\x0c' => space = true,
                        c => {
                            if space {
                                out.push(' ');
                                space = false;
                            }
                            out.push(c);
                        }
                    }
                }
                if space {
                    out.push(' ');
                }
                Cow::Owned(out)
            }
            false => Cow::Borrowed(s),
        };
        if s.is_empty() {
            return;
        }
        let marks = Value::Array(marks.to_vec());
        if let Some(last) = flow.line.last_mut()
            && last["type"] == "text"
            && last.get("marks").unwrap_or(&json!([])) == &marks
            && let Some(Value::String(text)) = last.get_mut("text")
        {
            if !(collapse && s == " " && text.ends_with(' ')) {
                text.push_str(&s);
            }
            return;
        }
        self.made(1);
        let mut node = json!({"type": "text", "text": s});
        if marks.as_array().is_some_and(|m| !m.is_empty()) {
            node["marks"] = marks;
        }
        flow.line.push(node);
    }

    fn hard_break(&mut self, flow: &mut Flow) {
        flow.newlines = 0;
        match self.allows(Feature::HardBreak) {
            true => {
                self.made(1);
                flow.line.push(json!({"type": "hardBreak"}));
            }
            false => {
                self.lose("feature:hardBreak");
                self.push_text(flow, " ", &[], true);
            }
        }
    }

    /// Ends the line in progress: a paragraph or heading of it, unless it holds nothing.
    /// A URL alone on a line WordPress would embed becomes an embed block.
    fn flush(&mut self, flow: &mut Flow) {
        flow.newlines = 0;
        let line = std::mem::take(&mut flow.line);
        let mut segment: Vec<Value> = Vec::new();
        let mut segments: Vec<Vec<Value>> = Vec::new();
        for node in line {
            step();
            if node["type"] == "hardBreak" {
                segments.push(std::mem::take(&mut segment));
            } else {
                segment.push(node);
            }
        }
        segments.push(segment);
        let mut kept: Vec<Value> = Vec::new();
        for (i, mut segment) in segments.into_iter().enumerate() {
            trim_edges(&mut segment);
            let lone_url = match segment.as_slice() {
                [t] if t.get("marks").is_none() => t["text"].as_str(),
                _ => None,
            };
            if let Some(url) = lone_url
                && let Some(name) = provider(url)
                && self.can_embed()
            {
                self.paragraph(flow, std::mem::take(&mut kept));
                let url = url.to_owned();
                self.made(1);
                flow.out.push(embed_node(&url, Some(name)));
                continue;
            }
            if i > 0 && !kept.is_empty() {
                kept.push(json!({"type": "hardBreak"}));
            }
            kept.extend(segment);
        }
        self.paragraph(flow, kept);
    }

    /// A paragraph, or a heading, of `line` trimmed, unless that leaves nothing.
    fn paragraph(&mut self, flow: &mut Flow, mut line: Vec<Value>) {
        trim_edges(&mut line);
        if line.is_empty() {
            return;
        }
        self.made(1);
        flow.out.push(match flow.heading {
            Some(level) => json!({"type": "heading", "attrs": {"level": level}, "content": line}),
            None => json!({"type": "paragraph", "content": line}),
        });
    }

    fn list(&mut self, n: NodeRef<DNode>, flow: &mut Flow, depth: usize, ordered: bool) {
        let (feature, t) = match ordered {
            true => (Feature::OrderedList, "orderedList"),
            false => (Feature::BulletList, "bulletList"),
        };
        if !self.allows(feature) {
            self.lose(&format!("feature:{t}"));
            self.flush(flow);
            for item in n.children() {
                match item.value() {
                    DNode::Element { name, attrs } if &*name.local == "li" => {
                        self.dropped(attrs, &[]);
                        self.children(item, flow, &mut Vec::new(), depth);
                    }
                    _ => self.node(item, flow, &mut Vec::new(), depth),
                }
                self.flush(flow);
            }
            return;
        }
        if depth + 3 > MAX_DEPTH {
            return self.raw(flow, n, "too-deep");
        }
        let mut items = Vec::new();
        for item in n.children() {
            step();
            if self.over() {
                return;
            }
            let content = match item.value() {
                DNode::Element { name, attrs } if &*name.local == "li" => {
                    self.dropped(attrs, &[]);
                    self.filled(item, depth + 2)
                }
                DNode::Text(t) if t.trim().is_empty() => continue,
                DNode::Comment(_) => {
                    self.node(item, &mut Flow::default(), &mut Vec::new(), depth);
                    continue;
                }
                DNode::Doc | DNode::Other => continue,
                _ => {
                    let mut f = Flow::default();
                    self.node(item, &mut f, &mut Vec::new(), depth + 2);
                    self.flush(&mut f);
                    if f.out.is_empty() {
                        continue;
                    }
                    f.out
                }
            };
            self.made(1);
            items.push(json!({"type": "listItem", "content": content}));
        }
        if items.is_empty() {
            return;
        }
        let mut list = json!({"type": t, "content": items});
        if let Some(start) = ordered
            .then(|| attr(n_attrs(n), "start"))
            .flatten()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|s| *s != 1 && *s <= MAX_START)
        {
            list["attrs"] = json!({"start": start});
        }
        self.block(flow, list);
    }

    /// A code block of `<pre>`'s text, its language from `<code class="language-x">`.
    fn pre(&mut self, n: NodeRef<DNode>, flow: &mut Flow) {
        let mut text = String::new();
        let mut language = None;
        for d in n.descendants().skip(1) {
            step();
            match d.value() {
                DNode::Text(t) => text.push_str(t),
                DNode::Element { name, .. } if &*name.local == "br" => text.push('\n'),
                DNode::Element { name, attrs } if &*name.local == "code" && language.is_none() => {
                    language = attr(attrs, "class")
                        .and_then(|c| {
                            c.split_ascii_whitespace()
                                .find_map(|w| w.strip_prefix("language-"))
                        })
                        .filter(|l| {
                            !l.is_empty()
                                && l.len() <= 32
                                && l.bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b"_+-".contains(&b))
                        })
                        .map(str::to_owned);
                }
                _ => {}
            }
        }
        let text = text.trim_end_matches('\n');
        if !self.allows(Feature::CodeBlock) {
            self.lose("feature:codeBlock");
            self.flush(flow);
            for (i, line) in text.split('\n').enumerate() {
                step();
                if i > 0 {
                    self.hard_break(flow);
                }
                self.push_text(flow, line, &[], false);
            }
            return self.flush(flow);
        }
        let mut code = json!({"type": "codeBlock"});
        if let Some(l) = language {
            code["attrs"] = json!({"language": l});
        }
        if !text.is_empty() {
            self.made(1);
            code["content"] = json!([{"type": "text", "text": text}]);
        }
        self.block(flow, code);
    }

    fn table(&mut self, n: NodeRef<DNode>, flow: &mut Flow, depth: usize) {
        if !self.allows(Feature::Table) {
            return self.raw(flow, n, "feature:table");
        }
        if depth + 4 > MAX_DEPTH {
            return self.raw(flow, n, "too-deep");
        }
        let mut rows = Vec::new();
        let mut caption = Vec::new();
        let mut groups = Vec::new();
        for part in n.children() {
            step();
            let DNode::Element { name, .. } = part.value() else {
                self.lose_comment(part);
                continue;
            };
            match &*name.local {
                "tr" => rows.push(part),
                "thead" | "tbody" | "tfoot" => {
                    groups.push(part);
                    for c in part.children() {
                        step();
                        self.lose_comment(c);
                    }
                    rows.extend(part.children().filter(
                        |r| matches!(r.value(), DNode::Element { name, .. } if &*name.local == "tr"),
                    ));
                }
                "caption" => caption.push(part),
                _ => {}
            }
        }
        for c in caption {
            self.dropped(n_attrs(c), &[]);
            self.flush(flow);
            self.children(c, flow, &mut Vec::new(), depth);
            self.flush(flow);
        }
        // What the cells lose counts only if the table stays one; kept as markup, it
        // loses nothing but its shape.
        let outside = std::mem::take(&mut self.losses);
        self.dropped(n_attrs(n), &[]);
        for g in groups {
            self.dropped(n_attrs(g), &[]);
        }
        let mut out_rows = Vec::new();
        for row in rows {
            step();
            self.dropped(n_attrs(row), &[]);
            let mut cells = Vec::new();
            for cell in row.children() {
                if self.over() {
                    self.losses = outside;
                    return;
                }
                let DNode::Element { name, attrs } = cell.value() else {
                    self.lose_comment(cell);
                    continue;
                };
                let t = match &*name.local {
                    "th" => "tableHeader",
                    "td" => "tableCell",
                    _ => continue,
                };
                self.dropped(attrs, &["colspan", "rowspan"]);
                let mut node = json!({"type": t, "content": self.filled(cell, depth + 3)});
                let mut spans = Map::new();
                for k in ["colspan", "rowspan"] {
                    let span = attr(attrs, k)
                        .and_then(|s| s.trim().parse::<u64>().ok())
                        .map_or(1, |s| s.clamp(1, MAX_SPAN));
                    if span != 1 {
                        spans.insert(k.into(), span.into());
                    }
                }
                if !spans.is_empty() {
                    node["attrs"] = spans.into();
                }
                self.made(1);
                cells.push(node);
            }
            if !cells.is_empty() {
                self.made(1);
                out_rows.push(json!({"type": "tableRow", "content": cells}));
            }
        }
        if out_rows.is_empty() {
            self.losses = outside;
            return;
        }
        let table = json!({"type": "table", "content": out_rows});
        // The shape rich text takes (every row as wide, no span past the last row) is the
        // validator's to judge; a table that misses it is kept as it was.
        let mut alone = json!({"type": "doc", "content": [table]});
        let inside = std::mem::replace(&mut self.losses, outside);
        if super::validate(&alone, self.ctx.kind, "body").is_err() {
            return self.raw(flow, n, "table-shape");
        }
        self.losses.merge(inside);
        let Value::Array(mut one) = alone["content"].take() else {
            return;
        };
        self.block(flow, one.remove(0));
    }

    fn upload_node(&self, image: &ImgRef) -> Option<Value> {
        if !self.allows(Feature::Upload) {
            return None;
        }
        let LinkRef::Doc { collection, id } = (self.ctx.images)(image)?;
        self.ctx.kind.upload_node(&collection)?;
        Some(
            json!({"type": "upload", "attrs": {"relationTo": collection, "value": id.to_string()}}),
        )
    }

    fn image(&mut self, n: NodeRef<DNode>, attrs: &[Attribute], flow: &mut Flow, marks: &[Value]) {
        if marks.iter().any(|m| m["type"] == "link") {
            self.lose("image-link");
        }
        let image = ImgRef {
            src: attr(attrs, "src").unwrap_or(""),
            alt: attr(attrs, "alt"),
            class: attr(attrs, "class"),
            id: None,
        };
        match self.upload_node(&image) {
            Some(node) => self.block(flow, node),
            None => self.raw(flow, n, "element:img"),
        }
    }

    fn gallery(
        &mut self,
        n: NodeRef<DNode>,
        attrs: &[Attribute],
        flow: &mut Flow,
        marks: &mut Vec<Value>,
        depth: usize,
    ) {
        let holds = gallery_holds(self.ctx.kind);
        let mut seen = std::collections::HashSet::new();
        let ids: Vec<u64> = attr(attrs, "ids")
            .unwrap_or("")
            .split(',')
            .filter_map(|s| s.trim().parse().ok())
            .filter(|id| seen.insert(*id))
            .take(GALLERY_IDS)
            .collect();
        let mut images = Vec::new();
        if let Some(holds) = holds {
            for id in &ids {
                step();
                let img = ImgRef {
                    id: Some(*id),
                    ..ImgRef::default()
                };
                match (self.ctx.images)(&img) {
                    Some(LinkRef::Doc { collection, id }) if collection == holds => {
                        images.push(Value::String(id.to_string()));
                    }
                    _ => {}
                }
            }
        }
        // Each file counts toward the text's size, as a node would.
        self.made(images.len());
        if images.is_empty() {
            self.lose("shortcode:gallery");
            return self.children(n, flow, marks, depth);
        }
        self.losses
            .add("gallery-image", (ids.len() - images.len()) as u64);
        let node = json!({"type": "block", "attrs": {"blockType": "gallery", "fields": {"images": images}}});
        self.block(flow, node);
    }

    fn can_embed(&self) -> bool {
        self.allows(Feature::Block) && self.ctx.kind.block("embed").is_some()
    }

    /// An embed block for `url`, if the field takes one and the URL is a web page's.
    fn embed(&mut self, flow: &mut Flow, url: &str) -> bool {
        if !self.can_embed() || !web_url(url) {
            return false;
        }
        self.block(flow, embed_node(url, provider(url)));
        true
    }
}

/// `line` without the breaks and blank text at its ends, and its end texts trimmed.
fn trim_edges(line: &mut Vec<Value>) {
    let blank = |n: &Value| {
        n["type"] == "hardBreak" || n["text"].as_str().is_some_and(|t| t.trim().is_empty())
    };
    while line.last().is_some_and(blank) {
        line.pop();
    }
    let start = line.iter().position(|n| !blank(n)).unwrap_or(line.len());
    line.drain(..start);
    if line.is_empty() {
        return;
    }
    let last = line.len() - 1;
    for (i, start) in [(0, true), (last, false)] {
        if let Some(Value::String(t)) = line[i].get_mut("text") {
            *t = match start {
                true => t.trim_start().to_owned(),
                false => t.trim_end().to_owned(),
            };
        }
    }
}

fn n_attrs<'t>(n: NodeRef<'t, DNode>) -> &'t [Attribute] {
    match n.value() {
        DNode::Element { attrs, .. } => attrs,
        _ => &[],
    }
}

/// The collection a `gallery` block's `images` field holds files from, when the field
/// takes that block: only files from there fit.
pub(super) fn gallery_holds(kind: &FieldKind) -> Option<String> {
    kind.block("gallery")
        .filter(|_| allows(kind, Feature::Block))
        .and_then(|b| b.fields.iter().find(|f| f.name == "images"))
        .and_then(|f| match &f.kind {
            FieldKind::Upload { relation_to, .. } if !relation_to.is_polymorphic() => {
                relation_to.targets().first().map(|t| (*t).to_owned())
            }
            _ => None,
        })
}

fn embed_node(url: &str, provider: Option<&str>) -> Value {
    let mut fields = json!({"url": url});
    if let Some(p) = provider {
        fields["provider"] = p.into();
    }
    json!({"type": "block", "attrs": {"blockType": "embed", "fields": fields}})
}
