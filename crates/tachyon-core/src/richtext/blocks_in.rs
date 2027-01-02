//! Block markup to rich text (S6): a post body as the WordPress block editor stores it,
//! HTML with its blocks marked by comments (`<!-- wp:paragraph -->…<!-- /wp:paragraph -->`),
//! read into a tree of blocks.
//!
//! The parser makes one pass over the body. Each search it makes either finds the
//! delimiter the pass then steps over or is remembered as finding none, attribute JSON is
//! capped at `MAX_ATTRS_JSON` and read once, blocks nest at most `MAX_BLOCK_DEPTH` deep
//! (deeper ones are kept whole, as their markup), and a body of more than `MAX_BLOCKS`
//! blocks is kept whole. The tree is built on a heap stack, never by recursion.

use std::collections::HashMap;
use std::ops::Range;

use serde_json::{Map, Value};

use super::MAX_NODES;
use super::html_in::Losses;
use super::step;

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
