//! What a Markdown write puts back. Markdown leaves out what its reader can't read: a
//! relationship or upload node whose document they can't read, and the link on text that
//! goes to one. A writer who sends that Markdown back never saw those, so replacing the text
//! with what they sent would delete content they couldn't see (#325). Each one goes back
//! where it was instead, as far as the text they sent still has that place.
//!
//! A node's place is its nearest preceding sibling the writer saw, or the start when none
//! precedes it. That sibling is found among the blocks the writer sent by content first: the
//! old and new blocks are aligned as the longest run of blocks whose Markdown is unchanged, so
//! a block that only moved because something was added or removed above it is still itself.
//! A block that changed (the typo fix) is counted on from the last block that matched, so an
//! edit inside it keeps the node behind it. Past the end, the node goes last. The same
//! alignment picks what each container, paragraph and block node is matched with below.
//! A node inside something the text no longer has (a list item deleted, a quote now a
//! paragraph) goes right after that thing's place in the nearest container holding blocks.
//! One inside a block node's text stays in that text, which is a field of its own: if the
//! block node isn't there with the same block type, the node goes with it, as everything
//! inside a removed block node does. A link goes back on its text, the run nearest where it
//! was in the paragraph matched; if that text was rewritten, the link goes with it.
//! A node or link to a collection the field no longer links to is left out: it couldn't be
//! saved, and leaving it out answers as no node would.

use serde_json::{Value, json};

use super::{BLOCK_NODES, RenderCtx, attr, children, is_link_mark, kind, markdown_out};
use crate::schema::{Field, FieldKind};

/// Whether the writer reads a link's target, by its collection and `value`.
pub type Reads<'a> = &'a dyn Fn(&str, &Value) -> bool;

/// Puts into `new`, the rich text a Markdown write sent for a field of `kind`, what `old`, the
/// text it replaces, held that the writer couldn't read (see the module). `ctx` is how the
/// writer's Markdown read showed what the text links to.
pub fn restore_unseen(
    old: &Value,
    new: &mut Value,
    kind: &FieldKind,
    ctx: &RenderCtx,
    reads: Reads,
) {
    // A document holds blocks, so nothing is left over for a container around it.
    container(old, new, kind, ctx, reads);
}

/// `text` without the nodes the writer can't read, at any depth: what a Markdown write that
/// puts them back (`restore_unseen`) doesn't replace.
pub fn without_unseen(text: &mut Value, reads: Reads) {
    if let Some(Value::Array(nodes)) = text.get_mut("content") {
        nodes.retain(|n| !unseen(n, reads));
        nodes.iter_mut().for_each(|n| without_unseen(n, reads));
    }
    if let Some(Value::Object(fields)) = text.pointer_mut("/attrs/fields") {
        fields
            .values_mut()
            .filter(|v| kind(v) == "doc")
            .for_each(|v| without_unseen(v, reads));
    }
}

/// A relationship or upload node whose document the writer can't read.
fn unseen(node: &Value, reads: Reads) -> bool {
    matches!(kind(node), "relationship" | "upload") && !read(node.get("attrs"), reads)
}

/// Whether a field of kind `k` still links to `link`'s collection, and holds its files when
/// `upload`: a node stored before its schema narrowed isn't put back.
fn allowed(k: &FieldKind, link: Option<&Value>, upload: bool) -> bool {
    let (FieldKind::RichText { relation_to, .. }, Some(to)) =
        (k, link.and_then(|l| l.get("relationTo")?.as_str()))
    else {
        return false;
    };
    relation_to.iter().any(|r| r == to) && (!upload || k.upload_node(to).is_some())
}

/// `unseen`, and put back: still allowed in a field of kind `k`.
fn kept(node: &Value, k: &FieldKind, reads: Reads) -> bool {
    unseen(node, reads) && allowed(k, node.get("attrs"), kind(node) == "upload")
}

/// Whether `link`, `{relationTo, value}`, goes to a document the writer reads.
fn read(link: Option<&Value>, reads: Reads) -> bool {
    link.and_then(|l| Some(reads(l.get("relationTo")?.as_str()?, l.get("value")?)))
        .unwrap_or(false)
}

/// Whether Markdown writes `node`, a block: not an empty paragraph, nor a node it can't
/// name, which the writer didn't see.
fn shows(node: &Value, k: &FieldKind, ctx: &RenderCtx) -> bool {
    match kind(node) {
        "paragraph" | "relationship" | "upload" => {
            !markdown_out::block_markdown(node, k, ctx).is_empty()
        }
        t => BLOCK_NODES.contains(&t),
    }
}

/// Whether `new` is how Markdown read `old` back: the same type, block type and file.
fn same(old: &Value, new: &Value) -> bool {
    kind(old) == kind(new)
        && match kind(old) {
            "block" => attr(old, "blockType") == attr(new, "blockType"),
            "upload" => {
                attr(old, "relationTo") == attr(new, "relationTo")
                    && attr(old, "value") == attr(new, "value")
            }
            _ => true,
        }
}

/// Puts back into `new`, read back from `old`, what the writer couldn't see among `old`'s
/// children and inside them. Returns the nodes with no place in `new` because it holds no
/// blocks (a list, a table row), for the container around it to take.
fn container(
    old: &Value,
    new: &mut Value,
    k: &FieldKind,
    ctx: &RenderCtx,
    reads: Reads,
) -> Vec<Value> {
    let blocks = matches!(
        kind(old),
        "doc" | "listItem" | "taskItem" | "blockquote" | "tableCell" | "tableHeader"
    );
    // A cell is one line of Markdown, its blocks one paragraph.
    let cell = matches!(kind(old), "tableCell" | "tableHeader");
    // The children the writer saw, each with the nodes they couldn't see right after it;
    // `first` holds those before any.
    let mut first = Vec::new();
    let mut seen: Vec<(&Value, Vec<Value>)> = Vec::new();
    for child in children(old) {
        if unseen(child, reads) {
            if kept(child, k, reads) {
                match seen.last_mut() {
                    Some((_, after)) => after.push(child.clone()),
                    None => first.push(child.clone()),
                }
            }
            continue;
        }
        if blocks && !shows(child, k, ctx) {
            continue;
        }
        seen.push((child, Vec::new()));
    }
    let olds: Vec<&Value> = seen.iter().map(|(c, _)| *c).collect();
    let twins = align(&olds, children(new), k, ctx, !cell);
    let len = children(new).len();
    // Each node to put back, with the index in `new` it goes before.
    let mut put: Vec<(usize, Value)> = first.into_iter().map(|n| (0, n)).collect();
    let mut orphans = Vec::new();
    for ((child, after), (j, own)) in seen.into_iter().zip(twins) {
        let twin = new
            .get_mut("content")
            .and_then(Value::as_array_mut)
            .and_then(|c| c.get_mut(j))
            .filter(|t| own && same(child, t));
        let lost = match twin {
            Some(twin) if !cell => descend(child, twin, k, ctx, reads),
            _ => unseen_inside(child, k, reads),
        };
        let at = (j + 1).min(len);
        match blocks {
            true => put.extend(lost.into_iter().chain(after).map(|n| (at, n))),
            false => orphans.extend(lost.into_iter().chain(after)),
        }
    }
    if cell {
        // Its links go back over the whole line, its blocks apart as Markdown wrote them.
        let line: Vec<&Value> = children(old)
            .iter()
            .filter(|b| matches!(kind(b), "paragraph" | "heading"))
            .flat_map(|b| children(b).iter().chain([&*HARD_BREAK]))
            .collect();
        if let Some(first) = new
            .get_mut("content")
            .and_then(Value::as_array_mut)
            .and_then(|c| c.first_mut())
            .filter(|p| kind(p) == "paragraph")
        {
            links(&line, first, k, reads);
        }
    }
    // A node the writer linked again by ID is in `new` already: each copy they sent stands
    // for one stored copy, which isn't put back twice.
    let link = |n: &Value| {
        let at = |k| {
            attr(n, k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        (kind(n).to_owned(), at("relationTo"), at("value"))
    };
    let mut sent: std::collections::HashMap<_, usize> = std::collections::HashMap::new();
    for n in children(new) {
        *sent.entry(link(n)).or_default() += 1;
    }
    put.retain(|(_, n)| match sent.get_mut(&link(n)) {
        Some(left @ 1..) => {
            *left -= 1;
            false
        }
        _ => true,
    });
    if put.is_empty() {
        return orphans;
    }
    let Some(obj) = new.as_object_mut() else {
        return orphans;
    };
    let Value::Array(content) = obj.entry("content").or_insert_with(|| json!([])) else {
        return orphans;
    };
    // In order of place, then as they were: the n-th goes after the n put back before it.
    put.sort_by_key(|(at, _)| *at);
    for (n, (at, node)) in put.into_iter().enumerate() {
        content.insert((at + n).min(content.len()), node);
    }
    orphans
}

/// The most cells the alignment's table may have; past it, blocks are counted.
const ALIGN_CELLS: usize = 1 << 20;

/// For each of `old`, the blocks the writer saw, the index of the block in `new` it became,
/// and whether that block is its own to descend into. With `by_content`, a block whose
/// Markdown is unchanged is matched first, in order (the longest common subsequence); any
/// other is counted on from the last block matched before it, or from the start, and owns
/// the block it lands on only if no block before it, matched or counted, took that one.
// shortcut: past ALIGN_CELLS (a thousand changed blocks against a thousand) only the
// unchanged blocks at either end are matched; use a linear-space diff if that shows up.
fn align(
    old: &[&Value],
    new: &[Value],
    k: &FieldKind,
    ctx: &RenderCtx,
    by_content: bool,
) -> Vec<(usize, bool)> {
    let mut twin: Vec<Option<usize>> = vec![None; old.len()];
    if by_content && !old.is_empty() && !new.is_empty() {
        let md = |n: &Value| match kind(n) {
            // An item is written inside its list.
            t @ ("listItem" | "taskItem") => {
                let list = if t == "taskItem" {
                    "taskList"
                } else {
                    "bulletList"
                };
                markdown_out::block_markdown(&json!({"type": list, "content": [n]}), k, ctx)
            }
            _ => markdown_out::block_markdown(n, k, ctx),
        };
        let a: Vec<String> = old.iter().map(|n| md(n)).collect();
        let b: Vec<String> = new.iter().map(md).collect();
        let mut head = 0;
        while head < a.len() && head < b.len() && a[head] == b[head] {
            twin[head] = Some(head);
            head += 1;
        }
        let mut tail = 0;
        while tail < a.len() - head
            && tail < b.len() - head
            && a[a.len() - 1 - tail] == b[b.len() - 1 - tail]
        {
            twin[a.len() - 1 - tail] = Some(b.len() - 1 - tail);
            tail += 1;
        }
        let (x, y) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
        if !x.is_empty() && !y.is_empty() && x.len() * y.len() <= ALIGN_CELLS {
            // lcs[i][j]: the longest common run of x[i..] and y[j..].
            let w = y.len() + 1;
            let mut lcs = vec![0u32; (x.len() + 1) * w];
            for i in (0..x.len()).rev() {
                for j in (0..y.len()).rev() {
                    lcs[i * w + j] = match x[i] == y[j] {
                        true => lcs[(i + 1) * w + j + 1] + 1,
                        false => lcs[(i + 1) * w + j].max(lcs[i * w + j + 1]),
                    };
                }
            }
            let (mut i, mut j) = (0, 0);
            while i < x.len() && j < y.len() {
                if x[i] == y[j] {
                    twin[head + i] = Some(head + j);
                    (i, j) = (i + 1, j + 1);
                } else if lcs[(i + 1) * w + j] >= lcs[i * w + j + 1] {
                    i += 1;
                } else {
                    j += 1;
                }
            }
        }
    }
    // A block taken twice would have the same nodes put back into it twice.
    let mut taken = vec![false; new.len()];
    for j in twin.iter().flatten() {
        taken[*j] = true;
    }
    let mut last: Option<(usize, usize)> = None;
    (0..old.len())
        .map(|i| match twin[i] {
            Some(j) => {
                last = Some((i, j));
                (j, true)
            }
            None => {
                let j = last.map_or(i, |(li, lj)| lj + (i - li));
                let own = taken.get(j).is_some_and(|t| !t);
                if own {
                    taken[j] = true;
                }
                (j, own)
            }
        })
        .collect()
}

static HARD_BREAK: std::sync::LazyLock<Value> =
    std::sync::LazyLock::new(|| json!({"type": "hardBreak"}));

/// Puts back into `new`, Markdown's reading of `old`, what the writer couldn't see inside
/// `old`. Returns what needs a container holding blocks further up.
fn descend(
    old: &Value,
    new: &mut Value,
    k: &FieldKind,
    ctx: &RenderCtx,
    reads: Reads,
) -> Vec<Value> {
    match kind(old) {
        "paragraph" | "heading" => {
            links(&children(old).iter().collect::<Vec<_>>(), new, k, reads);
            Vec::new()
        }
        "block" | "upload" => {
            body(old, new, k, ctx, reads);
            Vec::new()
        }
        _ => container(old, new, k, ctx, reads),
    }
}

/// The nodes the writer can't read anywhere inside `node` that are put back, block nodes'
/// own text aside.
fn unseen_inside(node: &Value, k: &FieldKind, reads: Reads) -> Vec<Value> {
    let mut out = Vec::new();
    for child in children(node) {
        match unseen(child, reads) {
            true if kept(child, k, reads) => out.push(child.clone()),
            true => {}
            false => out.extend(unseen_inside(child, k, reads)),
        }
    }
    out
}

/// Puts back into the rich text the block or upload node `new` holds what the writer
/// couldn't see of `old`'s: the one text Markdown writes inside its directive, if it has one.
fn body(old: &Value, new: &mut Value, k: &FieldKind, ctx: &RenderCtx, reads: Reads) {
    let defs: Option<&[Field]> = match kind(old) {
        "block" => attr(old, "blockType")
            .and_then(Value::as_str)
            .and_then(|t| k.block(t))
            .map(|b| &b.fields[..]),
        _ => attr(old, "relationTo")
            .and_then(Value::as_str)
            .and_then(|c| k.upload_node(c))
            .map(|n| &n.fields[..]),
    };
    let Some(fields) = attr(old, "fields").and_then(Value::as_object) else {
        return;
    };
    // The directive's text: its one field holding rich text.
    let texts: Vec<(&String, &FieldKind)> = fields
        .iter()
        .filter(|(_, v)| kind(v) == "doc")
        .filter_map(|(name, _)| {
            let f = defs?.iter().find(|f| &f.name == name)?;
            matches!(f.kind, FieldKind::RichText { .. }).then_some((name, &f.kind))
        })
        .collect();
    let [(name, inner)] = texts[..] else {
        return;
    };
    if let Some(twin) = new
        .pointer_mut(&format!("/attrs/fields/{name}"))
        .filter(|t| kind(t) == "doc")
    {
        container(&fields[name.as_str()], twin, inner, ctx, reads);
    }
}

/// The text a node adds to its line: a text node's, `\n` for a hard break.
fn line_of(n: &Value) -> &str {
    match kind(n) {
        "text" => n.get("text").and_then(Value::as_str).unwrap_or_default(),
        "hardBreak" => "\n",
        _ => "",
    }
}

/// A text node's marks.
fn marks(node: &Value) -> &[Value] {
    node.get("marks")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// How far from where a hidden link's text was, in bytes, it's looked for in the new line.
const LINK_WINDOW: usize = 1024;

/// Puts each link on the text of `old`, inline nodes, to a document the writer can't read
/// back on the same text in `new`, the paragraph Markdown read back: on the unlinked run
/// nearest where it was, after the run the link before it went on. It's looked for within
/// `LINK_WINDOW` of where it was, then of where the line's change in length moved it, then
/// just after the link before it. Text found in none of those counts as rewritten, and the
/// link goes with it, so the search costs the same whatever the line holds.
fn links(old: &[&Value], new: &mut Value, k: &FieldKind, reads: Reads) {
    // Each link to put back: where its text starts in the line, the text, the mark.
    let mut runs = Vec::new();
    let mut at = 0;
    for n in old {
        let text = line_of(n);
        let hidden = marks(n).iter().find(|m| {
            is_link_mark(m)
                && m.pointer("/attrs/doc")
                    .is_some_and(|d| !read(Some(d), reads) && allowed(k, Some(d), false))
        });
        if let Some(mark) = hidden.filter(|_| !text.is_empty()) {
            runs.push((at, text.to_owned(), mark.clone()));
        }
        at += text.len();
    }
    let Some(content) = new.get_mut("content").and_then(Value::as_array_mut) else {
        return;
    };
    if runs.is_empty() {
        return;
    }
    let open: Vec<bool> = content
        .iter()
        .map(|n| kind(n) == "text" && !marks(n).iter().any(is_link_mark))
        .collect();
    let starts: Vec<usize> = content
        .iter()
        .scan(0, |at, n| {
            let start = *at;
            *at += line_of(n).len();
            Some(start)
        })
        .collect();
    // Where each link goes: by node, its text's start and length, in order.
    let mut cuts: Vec<Vec<(usize, usize, Value)>> = vec![Vec::new(); content.len()];
    let new_len = starts
        .last()
        .map_or(0, |s| s + line_of(&content[content.len() - 1]).len());
    // How much longer the new line is than the old: one edit ahead of a link moved it by this.
    let shift = new_len as isize - at as isize;
    let mut from = (0, 0);
    for (was, text, mark) in runs {
        // The unlinked run of `text` in `lo..hi` nearest `near`.
        let find = |near: usize, lo: usize, hi: usize| {
            let mut best: Option<(usize, usize, usize)> = None;
            // The first node reaching into the window, by its start.
            let first = starts.partition_point(|s| *s <= lo).saturating_sub(1);
            for i in first.max(from.0)..content.len() {
                super::step();
                if starts[i] > hi || best.is_some_and(|(_, _, d)| starts[i] > near + d) {
                    break;
                }
                if !open[i] {
                    continue;
                }
                let line = line_of(&content[i]);
                let mut start = lo.saturating_sub(starts[i]);
                if i == from.0 {
                    start = start.max(from.1);
                }
                let mut end = (hi - starts[i]).min(line.len());
                while start < line.len() && !line.is_char_boundary(start) {
                    start += 1;
                }
                while end > start && !line.is_char_boundary(end) {
                    end -= 1;
                }
                if start >= end {
                    continue;
                }
                super::steps((end - start) / 1024);
                for (b, _) in line[start..end].match_indices(text.as_str()) {
                    let pos = starts[i] + start + b;
                    if best.is_none_or(|(_, _, d)| pos.abs_diff(near) < d) {
                        best = Some((i, start + b, pos.abs_diff(near)));
                    }
                    if pos >= near {
                        break;
                    }
                }
            }
            best
        };
        // Where it was; where one edit ahead of it moved it; just after the link before it.
        // Three windows at most, so the cost stays the same whatever the line holds.
        let after = starts.get(from.0).map_or(new_len, |s| s + from.1);
        let moved = was.saturating_add_signed(shift);
        let around = |near: usize| {
            let lo = near.saturating_sub(LINK_WINDOW);
            find(near, lo, near + text.len() + LINK_WINDOW)
        };
        // After the link before it, the first run: nearest `after`, as none is before it.
        let next = || find(after, after, after + text.len() + 2 * LINK_WINDOW);
        let best = around(was)
            .or_else(|| (moved != was).then(|| around(moved)).flatten())
            .or_else(next);
        if let Some((i, b, _)) = best {
            from = (i, b + text.len());
            cuts[i].push((b, text.len(), mark));
        }
    }
    let piece = |n: &Value, text: &str, mark: Option<Value>| {
        let mut n = n.clone();
        n["text"] = text.into();
        if let Some(mark) = mark {
            let mut all = marks(&n).to_vec();
            all.push(mark);
            n["marks"] = Value::Array(all);
        }
        n
    };
    let mut out = Vec::with_capacity(content.len());
    for (n, cuts) in content.drain(..).zip(cuts) {
        if cuts.is_empty() {
            out.push(n);
            continue;
        }
        let whole = line_of(&n).to_owned();
        let mut pos = 0;
        for (b, len, mark) in cuts {
            if b > pos {
                out.push(piece(&n, &whole[pos..b], None));
            }
            out.push(piece(&n, &whole[b..b + len], Some(mark)));
            pos = b + len;
        }
        if pos < whole.len() {
            out.push(piece(&n, &whole[pos..], None));
        }
    }
    *content = out;
}

#[cfg(test)]
mod tests {
    use super::super::tests::{A1, M1, M2, P1, P2, doc, media_file, para, text};

    /// A file nobody in these tests reads.
    const M9: &str = "0199d5c4-0000-7000-8000-0000000000d9";
    use super::super::{from_markdown, to_markdown};
    use super::*;

    /// Links to posts and media; a `callout` block holding a text of its own.
    fn field() -> FieldKind {
        let f: Field = serde_json::from_value(json!({"name": "body", "type": "richText",
        "relationTo": ["posts", "authors", "media"],
        "upload": {"collections": {"media": {}}},
        "blocks": [{"slug": "callout", "fields": [
            {"name": "body", "type": "richText", "relationTo": ["posts"]}
        ]}]}))
        .unwrap();
        f.kind
    }

    fn rel(id: &str) -> Value {
        json!({"type": "relationship", "attrs": {"relationTo": "posts", "value": id}})
    }

    fn file(id: &str) -> Value {
        json!({"type": "upload", "attrs": {"relationTo": "media", "value": id}})
    }

    fn link(s: &str, id: &str) -> Value {
        json!({"type": "text", "text": s, "marks": [{"type": "link", "attrs": {"doc": {"relationTo": "posts", "value": id}}}]})
    }

    fn p(s: &str) -> Value {
        para(json!([text(s)]))
    }

    /// Post `P1` (slug `hello`), author `A1` and media `M1` and `M2` read; post `P2` and
    /// media `M9` don't, unless `all` reads everything.
    fn with(all: bool, test: impl FnOnce(&RenderCtx, Reads)) {
        let none = |_: &str, _: &Value| None;
        let slug = |to: &str, v: &Value| match (to, v.as_str()?) {
            ("posts", P1) => Some("hello".to_owned()),
            ("authors", A1) => Some("ann".to_owned()),
            _ => None,
        };
        let reads = move |to: &str, v: &Value| {
            all || matches!(
                (to, v.as_str()),
                ("posts", Some(P1)) | ("authors", Some(A1)) | ("media", Some(M1 | M2))
            )
        };
        test(
            &RenderCtx {
                link_url: &none,
                title: &none,
                slug: &slug,
                upload: &media_file,
            },
            &reads,
        )
    }

    /// `old` as the writer reads it in Markdown, edited by `edit`, read back and put back.
    fn round_trip(old: &Value, all: bool, edit: impl FnOnce(String) -> String) -> Value {
        let mut out = Value::Null;
        with(all, |ctx, reads| {
            let md = edit(to_markdown(old, &field(), ctx));
            let mut new = from_markdown(&md, &field()).expect("valid Markdown");
            restore_unseen(old, &mut new, &field(), ctx, reads);
            out = new;
        });
        out
    }

    #[test]
    fn what_markdown_left_out_goes_back_where_it_was() {
        let old = doc(json!([
            rel(P2),
            p("a"),
            file(M9),
            rel(P2),
            p("b"),
            p("c"),
            file(M9)
        ]));
        assert_eq!(round_trip(&old, false, |md| md), old);
        // An edit inside the block before a node keeps the node behind it.
        let fixed = round_trip(&old, false, |md| md.replace('b', "B!"));
        assert_eq!(
            fixed,
            doc(json!([
                rel(P2),
                p("a"),
                file(M9),
                rel(P2),
                p("B!"),
                p("c"),
                file(M9)
            ]))
        );
        // Its place is counted: with `a` deleted, the nodes after it follow the first block
        // the writer still has.
        let gone = round_trip(&old, false, |md| md.replacen("a\n\n", "", 1));
        assert_eq!(
            gone,
            doc(json!([
                rel(P2),
                p("b"),
                file(M9),
                rel(P2),
                p("c"),
                file(M9)
            ]))
        );
        // Past the end, it goes last.
        assert_eq!(
            round_trip(&old, false, |_| "x".into()),
            doc(json!([rel(P2), p("x"), file(M9), rel(P2), file(M9)]))
        );
        // Blocks reversed: the longest run still in order (`c`) is matched, and keeps its
        // node; the rest are counted, so what followed `a` follows the first block.
        assert_eq!(
            round_trip(&old, false, |_| "c\n\nb\n\na".into()),
            doc(json!([
                rel(P2),
                p("c"),
                file(M9),
                rel(P2),
                file(M9),
                p("b"),
                p("a")
            ]))
        );
    }

    #[test]
    fn a_text_of_hidden_nodes_alone_keeps_them() {
        let old = doc(json!([rel(P2), file(M9)]));
        assert_eq!(round_trip(&old, false, |md| md), old);
        assert_eq!(
            round_trip(&old, false, |_| "new".into()),
            doc(json!([rel(P2), file(M9), p("new")]))
        );
    }

    #[test]
    fn a_writer_who_reads_everything_gets_what_they_sent() {
        let old = doc(json!([
            p("a"),
            rel(P2),
            file(M9),
            para(json!([link("x", P2)]))
        ]));
        let mut sent = Value::Null;
        with(true, |ctx, _| {
            sent = from_markdown(
                &to_markdown(&old, &field(), ctx).replace('a', "A"),
                &field(),
            )
            .unwrap();
        });
        assert_eq!(round_trip(&old, true, |md| md.replacen('a', "A", 1)), sent);
    }

    #[test]
    fn nodes_inside_go_back_inside_or_after_what_held_them() {
        let item = |content: Value| json!({"type": "listItem", "content": content});
        let list = |items: Value| json!({"type": "bulletList", "content": items});
        let quote = json!({"type": "blockquote", "content": [p("q"), rel(P2)]});
        let old = doc(json!([
            list(json!([
                item(json!([p("one")])),
                item(json!([p("two"), rel(P2)]))
            ])),
            quote
        ]));
        assert_eq!(round_trip(&old, false, |md| md), old);
        // The item holding it went: the node goes after the list. The quote is a paragraph
        // now: the node goes after it.
        assert_eq!(
            round_trip(&old, false, |_| "- one\n\nq".into()),
            doc(json!([
                list(json!([item(json!([p("one")]))])),
                rel(P2),
                p("q"),
                rel(P2)
            ]))
        );
        // Matched by content: with the first item gone, the second keeps its own.
        assert_eq!(
            round_trip(&old, false, |_| "- two".into()),
            doc(json!([
                list(json!([item(json!([p("two"), rel(P2)]))])),
                rel(P2)
            ]))
        );
    }

    #[test]
    fn a_block_nodes_text_keeps_its_own() {
        let callout = |body: Value| json!({"type": "block", "attrs": {"blockType": "callout", "fields": {"body": body}}});
        let old = doc(json!([callout(doc(json!([p("in"), rel(P2)]))), p("out")]));
        let back = round_trip(&old, false, |md| md.replace("in", "IN"));
        assert_eq!(
            back["content"][0]["attrs"]["fields"]["body"],
            doc(json!([p("IN"), rel(P2)]))
        );
        assert_eq!(back["content"][1], p("out"));
        // Without its block node, it goes with it.
        assert_eq!(
            round_trip(&old, false, |_| "out".into()),
            doc(json!([p("out")]))
        );
    }

    #[test]
    fn a_hidden_link_goes_back_on_its_text() {
        let old = doc(json!([para(json!([
            text("see the guide, "),
            link("guide", P2),
            text(" and "),
            link("this", P2)
        ]))]));
        assert_eq!(round_trip(&old, false, |md| md), old);
        let edited = round_trip(&old, false, |md| {
            md.replace("see", "See").replace("and", "or")
        });
        assert_eq!(
            edited,
            doc(json!([para(json!([
                text("See the guide, "),
                link("guide", P2),
                text(" or "),
                link("this", P2)
            ]))]))
        );
        // Text rewritten: the link goes with it.
        assert_eq!(
            round_trip(&old, false, |_| "gone".into()),
            doc(json!([p("gone")]))
        );
    }

    #[test]
    fn blocks_added_or_removed_above_keep_what_they_hold() {
        let callout = |body: Value| json!({"type": "block", "attrs": {"blockType": "callout", "fields": {"body": body}}});
        let read = para(json!([text("read "), link("guide", P2)]));
        let boxed = callout(doc(json!([p("in"), rel(P2)])));
        let old = doc(json!([p("intro"), read.clone(), boxed.clone(), rel(P2)]));
        // A new top: everything the writer saw only moved down one.
        let top = round_trip(&old, false, |md| format!("new top\n\n{md}"));
        assert_eq!(
            top,
            doc(json!([
                p("new top"),
                p("intro"),
                read.clone(),
                boxed.clone(),
                rel(P2)
            ]))
        );
        // The intro deleted: everything moved up one.
        let gone = round_trip(&old, false, |md| md.replacen("intro\n\n", "", 1));
        assert_eq!(gone, doc(json!([read.clone(), boxed.clone(), rel(P2)])));
        // Moved past an edited block: matched by content, not by count.
        let swapped = round_trip(&old, false, |_| {
            ":::callout\nin\n:::\n\nread guide!\n\nintro".into()
        });
        assert_eq!(swapped["content"][0], boxed);
        assert_eq!(
            swapped["content"][1],
            rel(P2),
            "behind the callout it followed"
        );
        assert_eq!(
            swapped["content"][2],
            para(json!([text("read "), link("guide", P2), text("!")]))
        );
        // A deleted block's count lands on one matched by content: that one keeps only its own.
        let linked = doc(json!([
            p("a"),
            para(json!([text("x "), link("b", P2)])),
            p("b")
        ]));
        let cut = round_trip(&linked, false, |md| md.replacen("x b\n\n", "", 1));
        assert_eq!(cut, doc(json!([p("a"), p("b")])));
    }

    #[test]
    fn what_the_field_no_longer_links_to_is_left_out() {
        let narrowed: Field = serde_json::from_value(json!({"name": "body", "type": "richText",
            "relationTo": ["authors"]}))
        .unwrap();
        let old = doc(json!([
            p("a"),
            rel(P2),
            file(M9),
            para(json!([link("x", P2)]))
        ]));
        let mut out = Value::Null;
        with(false, |ctx, reads| {
            let md = to_markdown(&old, &narrowed.kind, ctx);
            let mut new = from_markdown(&md, &narrowed.kind).unwrap();
            restore_unseen(&old, &mut new, &narrowed.kind, ctx, reads);
            out = new;
        });
        assert_eq!(out, doc(json!([p("a"), p("x")])));
    }

    #[test]
    fn a_node_linked_again_by_id_goes_in_once() {
        let old = doc(json!([p("a"), rel(P2)]));
        // The writer copied the hidden node's ID from a JSON read and linked it again.
        let mut new = doc(json!([p("a"), rel(P2)]));
        with(false, |ctx, reads| {
            restore_unseen(&old, &mut new, &field(), ctx, reads);
        });
        assert_eq!(new, old);
    }

    #[test]
    fn a_node_stored_twice_and_linked_again_once_keeps_both() {
        let old = doc(json!([p("a"), rel(P2), rel(P2)]));
        let mut new = doc(json!([p("a"), rel(P2)]));
        with(false, |ctx, reads| {
            restore_unseen(&old, &mut new, &field(), ctx, reads);
        });
        assert_eq!(new, old);
    }

    #[test]
    fn a_hidden_link_is_found_past_a_long_edit_ahead_of_it() {
        let x = |n: usize| "x".repeat(n);
        let old = doc(json!([para(json!([text("read "), link("guide", P2)]))]));
        // Text pasted ahead of it, inside its window and past it.
        for n in [900, 1100] {
            let pasted = round_trip(&old, false, |md| format!("{} {md}", x(n)));
            let want = para(json!([text(&format!("{} read ", x(n))), link("guide", P2)]));
            assert_eq!(pasted, doc(json!([want])), "{n} bytes pasted");
        }
        // Far into a long line, only the shift by the line's change in length finds it.
        let far = |head: &str| {
            doc(json!([para(json!([
                text(&format!("{head}{} read ", "y".repeat(3000))),
                link("guide", P2)
            ]))]))
        };
        let pasted = round_trip(&far(""), false, |md| format!("{} {md}", x(1100)));
        assert_eq!(pasted, far(&format!("{} ", x(1100))));
        // Text deleted ahead of it.
        for n in [900, 1100] {
            let long = doc(json!([para(json!([
                text(&format!("{} read ", x(n))),
                link("guide", P2)
            ]))]));
            let cut = round_trip(&long, false, |md| md.replacen(&format!("{} ", x(n)), "", 1));
            assert_eq!(cut, old, "{n} bytes deleted");
        }
        // Text pasted ahead and as much deleted after: the line keeps its length, so only the
        // link before each one finds it.
        let two = doc(json!([para(json!([
            link("a", P2),
            text(" "),
            link("b", P2),
            text(&format!(" {}", "y".repeat(1100)))
        ]))]));
        // After the link before it, the first run of its text, not the one nearest the
        // window's middle.
        let twice = doc(json!([para(json!([
            link("a", P2),
            text(" "),
            link("b", P2),
            text(&format!(" {}", "y".repeat(2100)))
        ]))]));
        let tail = format!(" {} b", "z".repeat(997));
        let first = round_trip(&twice, false, |_| format!("{} a b{tail}", x(1100)));
        assert_eq!(
            first,
            doc(json!([para(json!([
                text(&format!("{} ", x(1100))),
                link("a", P2),
                text(" "),
                link("b", P2),
                text(&tail)
            ]))]))
        );
        let moved = round_trip(&two, false, |_| format!("{} a b y", x(1100)));
        assert_eq!(
            moved,
            doc(json!([para(json!([
                text(&format!("{} ", x(1100))),
                link("a", P2),
                text(" "),
                link("b", P2),
                text(" y")
            ]))]))
        );
    }

    #[test]
    fn a_cell_takes_its_nodes_and_links_back() {
        // A table's first row reads back as its header.
        let cell = |content: Value| json!({"type": "tableHeader", "content": content});
        let table = |cells: Value| json!({"type": "table", "content": [{"type": "tableRow", "content": cells}]});
        let old = doc(json!([table(json!([cell(json!([
            para(json!([link("x", P2)])),
            file(M9)
        ]))]))]));
        assert_eq!(round_trip(&old, false, |md| md), old);
    }

    #[test]
    fn without_unseen_leaves_what_the_writer_reads() {
        let callout = json!({"type": "block", "attrs": {"blockType": "callout",
            "fields": {"body": doc(json!([rel(P2), rel(P1)]))}}});
        let mut text = doc(json!([
            rel(P2),
            file(M1),
            file(M9),
            callout,
            para(json!([link("x", P2)]))
        ]));
        with(false, |_, reads| without_unseen(&mut text, reads));
        let callout = json!({"type": "block", "attrs": {"blockType": "callout",
            "fields": {"body": doc(json!([rel(P1)]))}}});
        assert_eq!(
            text,
            doc(json!([file(M1), callout, para(json!([link("x", P2)]))]))
        );
    }
}
