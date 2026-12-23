//! Markdown in: GitHub-flavoured Markdown, with the extensions `to_markdown` writes
//! (`:::block{…}` directives, `::ref{…}`, `doc:` links and `<u>`), read into rich text.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{MAX_DEPTH, MAX_NODES};
use crate::query::{ValueKind, value_kind};
use crate::schema::{Field, FieldKind};
use crate::validate::{Errors, FieldError};

const HTML: &str = "raw HTML isn't allowed; the only tags are <u>…</u> and <br>";

const IMAGES: &str = "images must be media:<id>; `tachyon content push` uploads local paths";

const URLS: &str = "an image must be an upload, as media:<collection>/<id>, not a URL";

/// `dest` names a URL: it starts `//` or with a scheme, which a one-letter drive isn't.
/// Content push uses it too, so what the reader calls a URL and what push reads as a local
/// file can't drift apart.
pub fn is_url(dest: &str) -> bool {
    dest.starts_with("//")
        || dest.split_once(':').is_some_and(|(scheme, _)| {
            scheme.len() > 1
                && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        })
}

/// The ways a hard break may be written as HTML, where Markdown can't write `\` (W1-R36).
const BR: [&str; 3] = ["<br>", "<br/>", "<br />"];

/// The order a text node's marks are kept in.
const MARKS: &[&str] = &["bold", "italic", "underline", "strike", "link", "code"];

/// The most Markdown one value may hold, read before parsing: the input is untrusted.
const MAX_BYTES: usize = 1 << 20;

/// A refusal, on a line of the source.
type Refusal = (usize, String);

fn options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS
}

/// `src` as rich text for a field of `kind`, checked as `validate` checks it. Each error
/// but the size limit's starts with the line it's on (`line 3: …`); its path is the
/// node's, or empty when the Markdown itself can't be read. A document named by slug
/// (`doc:posts/intro`, `::ref`) is left as `{"relationTo", "slug", "line"}` for the
/// caller to find by what the writer may read; see `slug_refs_mut`.
pub fn from_markdown(src: &str, kind: &FieldKind) -> Result<Value, Vec<FieldError>> {
    let mut errors = Errors::all();
    match from_markdown_at(src, kind, "", &mut errors) {
        Some(doc) => Ok(doc),
        None => Err(errors.finish()),
    }
}

/// `from_markdown` for content push, which uploads local files: an image whose destination
/// is neither a URL nor `media:` is an upload node `{"path", "alt", "line", "span"}`, its
/// path as written and `span` the byte range `[start, end]` of the image in `src`, for the
/// caller to replace with the file's `relationTo` and `value`; see
/// `local_files_mut`. A relative link keeps its line, `{"href", "line"}`, and isn't refused
/// here: see `local_links`. The server never reads Markdown this way, and refuses both.
pub fn from_markdown_with_files(src: &str, kind: &FieldKind) -> Result<Value, Vec<FieldError>> {
    let mut errors = Errors::all();
    match read_at(src, kind, "", &mut errors, true) {
        Some(doc) => Ok(doc),
        None => Err(errors.finish()),
    }
}

/// `from_markdown`, for the field at `at`: its errors go into `errors`, their paths under
/// `at`, and `None` comes back if there are any.
pub(crate) fn from_markdown_at(
    src: &str,
    kind: &FieldKind,
    at: &str,
    errors: &mut Errors,
) -> Option<Value> {
    read_at(src, kind, at, errors, false)
}

/// `from_markdown_at`, keeping local images when `files` is set.
fn read_at(
    src: &str,
    kind: &FieldKind,
    at: &str,
    errors: &mut Errors,
    files: bool,
) -> Option<Value> {
    let under = |path: &str| match path {
        "" => at.to_owned(),
        path if at.is_empty() => path.to_owned(),
        path => format!("{at}.{path}"),
    };
    if src.len() > MAX_BYTES {
        errors.push(FieldError {
            path: at.to_owned(),
            message: format!("Markdown can be {MAX_BYTES} bytes at most"),
        });
        return None;
    }
    // A lone `\r` ends a line, as in CommonMark; as `\n`, lines are counted alike. One
    // byte for another, so offsets don't move.
    let bytes = src.as_bytes();
    let src: String = src
        .char_indices()
        .map(|(i, c)| match c {
            '\r' if bytes.get(i + 1) != Some(&b'\n') => '\n',
            c => c,
        })
        .collect();
    let mut doc = match Reader::new(&src, kind, files).read() {
        Ok(doc) => doc,
        Err((line, message)) => {
            errors.push(FieldError {
                path: at.to_owned(),
                message: format!("line {line}: {message}"),
            });
            return None;
        }
    };
    // Nodes carry their line until here, where it's moved aside for the errors below.
    let mut lines = Vec::new();
    each_node_at(&mut doc, kind, "", &mut |path, node| {
        if let Some(line) = node.remove("line").and_then(|l| l.as_u64()) {
            lines.push((path.to_owned(), line));
        }
    });
    // Checked as though every slug named a document: whether one does is the caller's call.
    let mut check = doc.clone();
    let before = errors.found();
    slug_refs_mut(&mut check, kind, &mut |slug_at, link| {
        // Slugs are looked up before field rules run, and Postgres can't take U+0000
        // (W1-R43).
        if link
            .get("slug")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains('\0'))
        {
            let line = link.get("line").and_then(Value::as_u64).unwrap_or(1);
            errors.push(FieldError {
                path: under(&format!("{slug_at}.slug")),
                message: format!("line {line}: {}", crate::validate::NUL),
            });
        }
        link.remove("slug");
        link.remove("line");
        link.insert("value".into(), Uuid::nil().to_string().into());
    });
    if errors.found() > before {
        return None;
    }
    // Checked as though each local file were already uploaded to the collection the reader
    // chose for it; the caller's output names none. Only the reader makes these nodes in
    // files mode (a written one is refused as it's read), and the server's reading leaves
    // any `path` for validation to refuse.
    if files {
        local_files_mut(&mut check, kind, &mut |_, file| {
            // A directive's fields are checked as any upload node's.
            file.retain(|k, _| k == "relationTo" || k == "fields");
            file.insert("value".into(), Uuid::nil().to_string().into());
        });
        local_files_mut(&mut doc, kind, &mut |_, file| {
            drop(file.remove("relationTo"))
        });
        // A relative link is checked as a safe one: the caller judges it.
        local_links_mut(&mut check, kind, &mut |link| {
            link.remove("line");
            link.insert("href".into(), "#".into());
        });
    }
    crate::validate::block_defaults(kind, &mut check);
    let mut found = errors.fresh();
    super::validate_within(&check, kind, at, &mut super::Budget::default(), &mut found);
    if found.is_empty() {
        return Some(doc);
    }
    errors.absorb(found, |e| {
        let path = e.path.strip_prefix(at).unwrap_or(&e.path);
        let path = path.trim_start_matches('.');
        let line = lines
            .iter()
            .filter(|(p, _)| path == *p || path.starts_with(&format!("{p}.")))
            .max_by_key(|(p, _)| p.len())
            .map_or(1, |(_, line)| *line);
        FieldError {
            message: format!("line {line}: {}", e.message),
            path: under(path),
        }
    });
    None
}

/// Calls `f` on each document `from_markdown`'s output names by slug, with where it sits
/// (`content.0.content.1.marks.0.attrs.doc`, `content.2.attrs`), at any depth, block
/// nodes' text included. `f` gets `{"relationTo", "slug", "line"}` to replace with `value`.
/// `kind` is the rich text field's, which says which block fields hold text.
pub fn slug_refs_mut(
    value: &mut Value,
    kind: &FieldKind,
    f: &mut impl FnMut(&str, &mut Map<String, Value>),
) {
    each_node_at(value, kind, "", &mut |path, node| {
        if let Some(Value::Array(marks)) = node.get_mut("marks") {
            for (m, mark) in marks.iter_mut().enumerate() {
                if let Some(Value::Object(doc)) = mark.pointer_mut("/attrs/doc")
                    && doc.contains_key("slug")
                {
                    f(&join(path, &format!("marks.{m}.attrs.doc")), doc);
                }
            }
        }
        if node.get("type").and_then(Value::as_str) == Some("relationship")
            && let Some(Value::Object(attrs)) = node.get_mut("attrs")
            && attrs.contains_key("slug")
        {
            f(&join(path, "attrs"), attrs);
        }
    });
}

/// Calls `f` on the attrs of each local image `from_markdown_with_files` read, with where
/// they sit (`content.2.attrs`), at any depth, block nodes' text included. `f` gets
/// `{"path", "alt", "line", "span"}` to replace with `relationTo` and `value`.
pub fn local_files_mut(
    value: &mut Value,
    kind: &FieldKind,
    f: &mut impl FnMut(&str, &mut Map<String, Value>),
) {
    each_node_at(value, kind, "", &mut |path, node| {
        if node.get("type").and_then(Value::as_str) == Some("upload")
            && let Some(Value::Object(attrs)) = node.get_mut("attrs")
            && attrs.contains_key("path")
        {
            f(&join(path, "attrs"), attrs);
        }
    });
}

/// The relative links (`[text](./file.pdf)`: no scheme, not starting `/` or `#`)
/// `from_markdown_with_files` read, at any depth, block nodes' text included: each `href`
/// and line. The server refuses them; content push says why first.
pub fn local_links(value: &Value, kind: &FieldKind) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    local_links_mut(&mut value.clone(), kind, &mut |link| {
        let href = link.get("href").and_then(Value::as_str).unwrap_or_default();
        let line = link.get("line").and_then(Value::as_u64).unwrap_or(1);
        out.push((href.to_owned(), line));
    });
    out
}

/// Calls `f` on the attrs of each link mark holding a `line`: in files mode, a relative one.
fn local_links_mut(
    value: &mut Value,
    kind: &FieldKind,
    f: &mut impl FnMut(&mut Map<String, Value>),
) {
    each_node_at(value, kind, "", &mut |_, node| {
        if let Some(Value::Array(marks)) = node.get_mut("marks") {
            for mark in marks {
                if mark.get("type").and_then(Value::as_str) == Some("link")
                    && let Some(Value::Object(attrs)) = mark.get_mut("attrs")
                    && attrs.contains_key("line")
                {
                    f(attrs);
                }
            }
        }
    });
}

/// An `href` with no scheme that starts with neither `/` nor `#`: a path relative to the
/// Markdown file.
fn is_relative(href: &str) -> bool {
    let scheme = href.split_once(':').is_some_and(|(s, _)| {
        s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    });
    !scheme && !href.starts_with(['/', '#'])
}

fn join(path: &str, rest: &str) -> String {
    match path {
        "" => rest.to_owned(),
        _ => format!("{path}.{rest}"),
    }
}

/// Calls `f` on `node` and every node inside it, each with its path as validation names
/// it. Of a block or upload node, only its own rich text fields are followed (and nodes in
/// those), not rich text inside its groups or lists. `kind` is the text's field; a json
/// value shaped like rich text is data, never walked (W1-R44).
pub(super) fn each_node_at(
    node: &mut Value,
    kind: &FieldKind,
    path: &str,
    f: &mut impl FnMut(&str, &mut Map<String, Value>),
) {
    let Value::Object(obj) = node else { return };
    f(path, obj);
    if let Some(Value::Array(children)) = obj.get_mut("content") {
        for (i, child) in children.iter_mut().enumerate() {
            each_node_at(child, kind, &join(path, &format!("content.{i}")), f);
        }
    }
    if let Some((upload, key)) = super::node_type_key(obj)
        && let Some(Value::Object(attrs)) = obj.get_mut("attrs")
    {
        let defs = kind.node_type(upload, &key).unwrap_or(&[]);
        if let Some(Value::Object(fields)) = attrs.get_mut("fields") {
            for (name, text) in fields.iter_mut() {
                if let Some(def) = defs.iter().find(|d| d.name == *name)
                    && matches!(def.kind, FieldKind::RichText { .. })
                {
                    each_node_at(
                        text,
                        &def.kind,
                        &join(path, &format!("attrs.fields.{name}")),
                        f,
                    );
                }
            }
        }
    }
}

/// A node of type `t` from `line`, which `from_markdown` moves aside once the tree is built.
fn node(t: &str, line: usize) -> Map<String, Value> {
    let mut n = Map::new();
    n.insert("type".into(), t.into());
    n.insert("line".into(), line.into());
    n
}

struct Reader<'s, 'k> {
    src: &'s str,
    /// Where each line starts.
    starts: Vec<usize>,
    /// The lines holding a directive, each with where its colons start, until it's read.
    directives: HashMap<usize, usize>,
    /// The directive lines the parser reads inside a list item.
    listed: HashSet<usize>,
    root: &'k FieldKind,
    stack: Vec<Frame<'k>>,
    /// The marks on text read now, the outermost first.
    marks: Vec<Value>,
    nodes: usize,
    /// Whether an image may name a local file (`from_markdown_with_files`).
    files: bool,
}

struct Frame<'k> {
    line: usize,
    open: Open<'k>,
    children: Vec<Value>,
}

enum Open<'k> {
    /// The document.
    Doc,
    /// A node that takes its children when it ends.
    Node(Map<String, Value>),
    /// A paragraph Markdown leaves unsaid, in a tight list item or a table cell.
    Loose,
    /// A list: whether each item read so far was a task, and how.
    List {
        start: Option<u64>,
        tasks: Vec<Option<bool>>,
    },
    /// An item, and its task marker once read.
    Item(Option<bool>),
    TableRow {
        head: bool,
    },
    Code {
        language: Option<String>,
        text: String,
    },
    /// A directive's line, read from the source when it ends.
    Directive,
    /// An HTML block, which may only be a hard break.
    Html(String),
    /// An image's alt text, past its upload node, which is already in the paragraph: how
    /// many images inside it are still open, and the text so far where it's kept (a local
    /// file's, for its upload).
    Image {
        open: usize,
        alt: Option<String>,
    },
    /// A block or upload directive's text, until the line that closes it. `name` is as
    /// written (`callout`, `media:media/<id>`); `file` the upload node's collection and ID;
    /// `text` the node's one rich text field, which holds it.
    Body {
        colons: usize,
        name: String,
        file: Option<(String, String)>,
        fields: Map<String, Value>,
        text: Option<&'k Field>,
    },
}

impl<'s, 'k> Reader<'s, 'k> {
    fn new(src: &'s str, root: &'k FieldKind, files: bool) -> Self {
        let starts = std::iter::once(0)
            .chain(src.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Self {
            src,
            starts,
            directives: HashMap::new(),
            listed: HashSet::new(),
            root,
            stack: vec![Frame {
                line: 1,
                open: Open::Doc,
                children: Vec::new(),
            }],
            marks: Vec::new(),
            nodes: 0,
            files,
        }
    }

    /// The 1-based line `offset` is on.
    fn line(&self, offset: usize) -> usize {
        self.starts.partition_point(|&s| s <= offset)
    }

    /// `src` with each directive line's colons turned into an ATX heading's `#` and spaces,
    /// at the same offsets, so the parser reads it as a line of its own wherever it sits (in
    /// a list item, a quote) and can't run it into the lines around it. Lines in code and
    /// HTML blocks are left as they are.
    fn patch(&mut self) -> String {
        // Every line that looks like a directive is patched first, so the parse that finds
        // code and HTML blocks sees the lines as the real parse will (W1-R38).
        let mut out = self.src.as_bytes().to_vec();
        let mut found = Vec::new();
        for (n, &start) in self.starts.iter().enumerate() {
            let end = self.starts.get(n + 1).copied().unwrap_or(self.src.len());
            let Some(offset) = directive_at(&self.src[start..end]) else {
                continue;
            };
            let at = start + offset;
            let colons = out[at..].iter().take_while(|&&b| b == b':').count();
            out[at] = b'#';
            out[at + 1..at + colons].fill(b' ');
            found.push((n + 1, at, colons));
        }
        let patched = String::from_utf8(out).expect("only ASCII colons were replaced");
        let mut verbatim: Vec<Range<usize>> = Vec::new();
        let mut items: Vec<Range<usize>> = Vec::new();
        for (e, r) in Parser::new_ext(&patched, options()).into_offset_iter() {
            match e {
                Event::Start(Tag::CodeBlock(_) | Tag::HtmlBlock) => verbatim.push(r),
                Event::Start(Tag::Item) => items.push(r),
                _ => {}
            }
        }
        // Lines in code and HTML blocks are put back as they were.
        let mut out = patched.into_bytes();
        for (line, at, colons) in found {
            // Sorted and apart, as blocks are.
            let i = verbatim.partition_point(|r| r.end <= at);
            if verbatim.get(i).is_some_and(|r| r.contains(&at)) {
                out[at..at + colons].fill(b':');
            } else {
                self.directives.insert(line, at);
                if items.iter().any(|r| r.contains(&at)) {
                    self.listed.insert(line);
                }
            }
        }
        String::from_utf8(out).expect("only ASCII colons were replaced")
    }

    fn read(mut self) -> Result<Value, Refusal> {
        let patched = self.patch();
        for (event, range) in Parser::new_ext(&patched, options()).into_offset_iter() {
            let line = self.line(range.start);
            if let Open::Image { open, alt } = &mut self.top().open {
                match event {
                    Event::Start(Tag::Image { .. }) => *open += 1,
                    Event::End(TagEnd::Image) if *open == 0 => {
                        let alt = alt.take();
                        self.stack.pop();
                        if let Some(alt) = alt
                            && let Some(Value::Object(file)) = self.top().children.last_mut()
                        {
                            // Nothing lands in the paragraph between the node and its alt.
                            debug_assert!(file["attrs"].get("path").is_some(), "{file:?}");
                            file["attrs"]["alt"] = alt.into();
                        }
                    }
                    Event::End(TagEnd::Image) => *open -= 1,
                    Event::Text(s) | Event::Code(s) => {
                        if let Some(alt) = alt {
                            alt.push_str(&s);
                        }
                    }
                    Event::SoftBreak | Event::HardBreak => {
                        if let Some(alt) = alt {
                            alt.push(' ');
                        }
                    }
                    _ => {}
                }
                continue;
            }
            // A directive's line is read from the source, not as a heading's text.
            if matches!(self.top().open, Open::Directive)
                && !matches!(event, Event::End(TagEnd::Heading(_)))
            {
                continue;
            }
            let image = matches!(event, Event::Start(Tag::Image { .. }));
            self.event(event, line)?;
            // A local image keeps where it sits in the source: content push writes its
            // upload there.
            if image && matches!(self.top().open, Open::Image { alt: Some(_), .. }) {
                let at = self.stack.len() - 2;
                if let Some(Value::Object(file)) = self.stack[at].children.last_mut() {
                    file["attrs"]["span"] = json!([range.start, range.end]);
                }
            }
        }
        if let Some(&line) = self.directives.keys().min() {
            // Where the parser put it, not how the line looks: four spaces in, a marker
            // after a paragraph is the paragraph's text, and under an item it's a nested one.
            let msg = if self.listed.contains(&line) {
                "a directive can't sit inside a list item; put it on its own line, outside the list"
                    .into()
            } else {
                "a directive must start its own line, indented less than four spaces".into()
            };
            return Err((line, msg));
        }
        if let Some(Frame {
            line,
            open: Open::Body { colons, name, .. },
            ..
        }) = self.stack.last()
        {
            return Err((
                *line,
                format!("`{}{name}` is never closed", ":".repeat(*colons)),
            ));
        }
        let root = self.stack.pop().expect("the document is never closed");
        Ok(json!({"type": "doc", "content": root.children}))
    }

    fn top(&mut self) -> &mut Frame<'k> {
        self.stack.last_mut().expect("the document is never closed")
    }

    /// The field whose rich text is being read: the innermost block's, or the root.
    fn kind(&self) -> &'k FieldKind {
        self.stack
            .iter()
            .rev()
            .find_map(|f| match f.open {
                Open::Body { text, .. } => Some(text.map_or(self.root, |f| &f.kind)),
                _ => None,
            })
            .unwrap_or(self.root)
    }

    /// Refuses a node at the next depth, past the limits, before reading any further.
    fn room(&mut self, line: usize) -> Result<(), Refusal> {
        if self.stack.len() > MAX_DEPTH {
            return Err((line, format!("nests more than {MAX_DEPTH} levels deep")));
        }
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err((line, format!("holds more than {MAX_NODES} nodes")));
        }
        Ok(())
    }

    fn open(&mut self, line: usize, open: Open<'k>) -> Result<(), Refusal> {
        self.room(line)?;
        self.stack.push(Frame {
            line,
            open,
            children: Vec::new(),
        });
        Ok(())
    }

    fn push(&mut self, node: Map<String, Value>) -> Result<(), Refusal> {
        let line = node.get("line").and_then(Value::as_u64).unwrap_or(1) as usize;
        self.room(line)?;
        self.top().children.push(Value::Object(node));
        Ok(())
    }

    /// Adds a node built from a frame, already counted when it opened.
    fn finish(&mut self, node: Map<String, Value>) {
        self.top().children.push(Value::Object(node));
    }

    /// Opens the paragraph a tight list item or a table cell leaves unsaid.
    fn inline(&mut self, line: usize) -> Result<(), Refusal> {
        let blocks = match &self.top().open {
            Open::Doc | Open::Body { .. } | Open::Item(_) => true,
            Open::Node(n) => matches!(
                n["type"].as_str(),
                Some("blockquote" | "tableCell" | "tableHeader")
            ),
            _ => false,
        };
        if blocks {
            self.open(line, Open::Loose)?;
        }
        Ok(())
    }

    fn close_loose(&mut self) -> Result<(), Refusal> {
        if matches!(self.top().open, Open::Loose) {
            let frame = self.stack.pop().expect("just seen");
            self.paragraph(node("paragraph", frame.line), frame)?;
        }
        Ok(())
    }

    /// A paragraph or heading: the end of the text `<u>` can mark. A paragraph that is
    /// one image is its upload node.
    fn paragraph(&mut self, mut n: Map<String, Value>, frame: Frame<'k>) -> Result<(), Refusal> {
        if !self.marks.is_empty() {
            return Err((frame.line, "`<u>` is never closed".into()));
        }
        let image = |c: &Value| c["type"] == "upload";
        if frame.children.iter().any(image) {
            return match &frame.children[..] {
                [upload] if n["type"] == "paragraph" => {
                    self.finish(upload.as_object().expect("a node").clone());
                    Ok(())
                }
                _ => Err((
                    frame.line,
                    "an image must stand alone in its paragraph, with a blank line around it"
                        .into(),
                )),
            };
        }
        if !frame.children.is_empty() {
            n.insert("content".into(), frame.children.into());
        }
        self.finish(n);
        Ok(())
    }

    fn event(&mut self, event: Event, line: usize) -> Result<(), Refusal> {
        match event {
            Event::Start(tag) => self.start(tag, line),
            Event::End(tag) => self.end(tag),
            Event::Text(s) => self.text(&s, line, None),
            Event::Code(s) => self.text(&s, line, Some(json!({"type": "code"}))),
            Event::SoftBreak => self.text(" ", line, None),
            Event::HardBreak => {
                self.inline(line)?;
                self.push(node("hardBreak", line))
            }
            Event::Rule => {
                self.close_loose()?;
                self.push(node("horizontalRule", line))
            }
            Event::TaskListMarker(checked) => {
                if let Some(Open::Item(task)) = self
                    .stack
                    .iter_mut()
                    .rev()
                    .map(|f| &mut f.open)
                    .find(|o| matches!(o, Open::Item(_)))
                {
                    *task = Some(checked);
                }
                Ok(())
            }
            Event::InlineHtml(tag) => match &*tag {
                "<u>" => self.mark(json!({"type": "underline"}), line),
                "</u>" => self.unmark("underline", line),
                t if BR.contains(&t) => {
                    self.inline(line)?;
                    self.push(node("hardBreak", line))
                }
                _ => Err((line, HTML.into())),
            },
            // A paragraph holding only a hard break reads as an HTML block (W1-R36).
            Event::Html(html) => match &mut self.top().open {
                Open::Html(text) => {
                    text.push_str(&html);
                    Ok(())
                }
                _ => Err((line, HTML.into())),
            },
            // Footnotes, math and the like, which the options leave off.
            _ => Err((line, "this Markdown isn't supported".into())),
        }
    }

    /// Puts `mark` on the text that follows. One already on refuses as validation would,
    /// before nesting (`*_*_…`) can make every text node copy a long list.
    fn mark(&mut self, mark: Value, line: usize) -> Result<(), Refusal> {
        if let Some(t) = self.marks.iter().find(|m| m["type"] == mark["type"]) {
            return Err((
                line,
                format!("`{}` is applied twice", t["type"].as_str().unwrap_or("")),
            ));
        }
        self.inline(line)?;
        self.marks.push(mark);
        Ok(())
    }

    fn unmark(&mut self, t: &str, line: usize) -> Result<(), Refusal> {
        match self.marks.iter().rposition(|m| m["type"] == t) {
            Some(i) => {
                self.marks.remove(i);
                Ok(())
            }
            None => Err((line, "`</u>` closes nothing".into())),
        }
    }

    fn text(&mut self, s: &str, line: usize, code: Option<Value>) -> Result<(), Refusal> {
        if let Open::Code { text, .. } = &mut self.top().open {
            text.push_str(s);
            return Ok(());
        }
        if s.is_empty() {
            return Ok(());
        }
        self.inline(line)?;
        let mut marks = self.marks.clone();
        marks.extend(code);
        // In one order, whatever order the delimiters gave: `***both***` reads as either.
        marks.sort_by_key(|m| MARKS.iter().position(|t| m["type"] == *t));
        // Text the parser hands over in pieces, under the same marks, is one node.
        if let Some(Value::Object(last)) = self.top().children.last_mut()
            && last["type"] == "text"
            && last
                .get("marks")
                .map_or(marks.is_empty(), |m| *m == json!(marks))
            && let Some(Value::String(text)) = last.get_mut("text")
        {
            text.push_str(s);
            return Ok(());
        }
        let mut n = node("text", line);
        n.insert("text".into(), s.into());
        if !marks.is_empty() {
            n.insert("marks".into(), marks.into());
        }
        self.push(n)
    }

    fn start(&mut self, tag: Tag, line: usize) -> Result<(), Refusal> {
        let mark = match &tag {
            Tag::Emphasis => Some(json!({"type": "italic"})),
            Tag::Strong => Some(json!({"type": "bold"})),
            Tag::Strikethrough => Some(json!({"type": "strike"})),
            Tag::Link {
                link_type,
                dest_url,
                title,
                ..
            } => {
                if !title.is_empty() {
                    return Err((
                        line,
                        "link titles aren't kept; leave out the quoted title".into(),
                    ));
                }
                let mut attrs = link(*link_type, dest_url, line)?;
                // Content push says whether a relative link names a local file, by its line.
                if self.files && attrs["href"].as_str().is_some_and(is_relative) {
                    attrs["line"] = line.into();
                }
                Some(json!({"type": "link", "attrs": attrs}))
            }
            Tag::Image {
                dest_url, title, ..
            } => return self.image(dest_url, title, line),
            _ => None,
        };
        if let Some(mark) = mark {
            return self.mark(mark, line);
        }
        self.close_loose()?;
        let open = match tag {
            Tag::Paragraph => Open::Node(node("paragraph", line)),
            Tag::Heading { .. } if self.directives.contains_key(&line) => Open::Directive,
            Tag::Heading { level, .. } => {
                let mut n = node("heading", line);
                n.insert("attrs".into(), json!({"level": level as u8}));
                Open::Node(n)
            }
            Tag::BlockQuote(_) => Open::Node(node("blockquote", line)),
            Tag::CodeBlock(kind) => Open::Code {
                language: match kind {
                    CodeBlockKind::Fenced(info) if !info.trim().is_empty() => {
                        Some(info.trim().to_owned())
                    }
                    _ => None,
                },
                text: String::new(),
            },
            Tag::List(start) => Open::List {
                start,
                tasks: Vec::new(),
            },
            Tag::Item => Open::Item(None),
            Tag::Table(columns) => {
                if columns.iter().any(|a| *a != Alignment::None) {
                    return Err((
                        line,
                        "tables can't align columns; leave the colons out of the line under the header"
                            .into(),
                    ));
                }
                Open::Node(node("table", line))
            }
            Tag::TableHead => Open::TableRow { head: true },
            Tag::TableRow => Open::TableRow { head: false },
            Tag::TableCell => {
                let head = matches!(self.top().open, Open::TableRow { head: true });
                Open::Node(node(if head { "tableHeader" } else { "tableCell" }, line))
            }
            Tag::HtmlBlock => Open::Html(String::new()),
            _ => return Err((line, "this Markdown isn't supported".into())),
        };
        self.open(line, open)
    }

    fn end(&mut self, tag: TagEnd) -> Result<(), Refusal> {
        let line = self.stack.last().map_or(1, |f| f.line);
        match tag {
            TagEnd::Emphasis => return self.unmark("italic", line),
            TagEnd::Strong => return self.unmark("bold", line),
            TagEnd::Strikethrough => return self.unmark("strike", line),
            TagEnd::Link => return self.unmark("link", line),
            _ => {}
        }
        self.close_loose()?;
        let frame = self.stack.pop().expect("ends match starts");
        let (line, children) = (frame.line, frame.children);
        match frame.open {
            Open::Node(n) if matches!(n["type"].as_str(), Some("paragraph" | "heading")) => {
                return self.paragraph(
                    n,
                    Frame {
                        line,
                        open: Open::Doc,
                        children,
                    },
                );
            }
            Open::Node(mut n) => {
                n.insert("content".into(), filled(children, line).into());
                self.finish(n);
            }
            Open::Item(task) => {
                if let Open::List { tasks, .. } = &mut self.top().open {
                    tasks.push(task);
                }
                let mut n = node("listItem", line);
                n.insert("content".into(), filled(children, line).into());
                self.finish(n);
            }
            Open::List { start, tasks } => {
                let n = list(start, &tasks, children, line)?;
                self.finish(n);
            }
            Open::TableRow { .. } => {
                let mut n = node("tableRow", line);
                n.insert("content".into(), children.into());
                self.finish(n);
            }
            Open::Code { language, mut text } => {
                let mut n = node("codeBlock", line);
                if let Some(language) = language {
                    n.insert("attrs".into(), json!({ "language": language }));
                }
                if text.ends_with('\n') {
                    text.pop();
                }
                if !text.is_empty() {
                    n.insert("content".into(), json!([{"type": "text", "text": text}]));
                }
                self.finish(n);
            }
            Open::Html(text) => {
                if !BR.contains(&text.trim()) {
                    return Err((line, HTML.into()));
                }
                let mut n = node("paragraph", line);
                n.insert("content".into(), json!([{"type": "hardBreak"}]));
                self.room(line)?;
                self.finish(n);
            }
            Open::Directive => {
                self.nodes -= 1;
                self.directive(line)?;
            }
            Open::Body { colons, name, .. } => {
                return Err((
                    line,
                    format!("`{}{name}` is never closed", ":".repeat(colons)),
                ));
            }
            Open::Doc | Open::Loose | Open::Image { .. } => {
                unreachable!("never ended by the parser")
            }
        }
        Ok(())
    }

    /// An image, `![alt](media:<collection>/<id>)` or `media:<id>` where the field holds
    /// files from one collection only: an upload node, which its paragraph becomes. A
    /// `media:` image's alt text is the file's own, so what's written there is dropped. In
    /// files mode, an image naming neither a URL nor `media:` is a local file: its node
    /// holds the path as written, its line, its alt text (which content push gives a new
    /// upload) and its span, the bytes of the source the image takes.
    fn image(&mut self, dest: &str, title: &str, line: usize) -> Result<(), Refusal> {
        if !title.is_empty() {
            return Err((
                line,
                "image titles aren't kept; leave out the quoted title".into(),
            ));
        }
        if !self.marks.is_empty() {
            return Err((
                line,
                "an image can't be linked or marked; give it a paragraph of its own".into(),
            ));
        }
        let local = !dest.starts_with("media:");
        if local && (is_url(dest) || !self.files) {
            return Err((line, if is_url(dest) { URLS } else { IMAGES }.into()));
        }
        let attrs = match local {
            // The collection is the reader's, for the check: the caller chooses its own.
            true => match self.kind().upload_targets().first() {
                Some(to) => json!({"relationTo": to, "path": dest, "alt": "", "line": line}),
                None => return Err((line, "this field can't hold files".into())),
            },
            false => {
                let (to, id) = self.file(dest, line)?;
                json!({"relationTo": to, "value": id})
            }
        };
        self.inline(line)?;
        let mut n = node("upload", line);
        n.insert("attrs".into(), attrs);
        self.push(n)?;
        // Not a node: it only reads the alt text past.
        self.stack.push(Frame {
            line,
            open: Open::Image {
                open: 0,
                alt: local.then(String::new),
            },
            children: Vec::new(),
        });
        Ok(())
    }

    /// Whether `dest` (after `media:`) names a file this field holds by ID: `<id>`, or
    /// `<collection>/<id>` with one of its collections, an ID being a UUID.
    fn names_file(&self, dest: &str) -> bool {
        let uuid = |s: &str| uuid::Uuid::try_parse(s).is_ok();
        match dest.split_once('/') {
            Some((to, id)) => self.kind().upload_targets().contains(&to) && uuid(id),
            None => uuid(dest),
        }
    }

    /// The collection a local file at `path` is read as going to, for its fields' kinds:
    /// the one its folder is named for (`../photos/b.png`), as content push picks, else the
    /// field's first. Content push settles the real one.
    fn folder_target(&self, path: &str, line: usize) -> Result<String, Refusal> {
        let targets = self.kind().upload_targets();
        let folder = path.rsplit('/').nth(1);
        match targets
            .iter()
            .find(|t| Some(**t) == folder)
            .or(targets.first())
        {
            Some(t) => Ok((*t).to_owned()),
            None => Err((line, "this field can't hold files".into())),
        }
    }

    /// The file `dest` names, `media:<collection>/<id>` or `media:<id>` where the field
    /// holds files from one collection only: its collection and ID.
    fn file(&self, dest: &str, line: usize) -> Result<(String, String), Refusal> {
        let rest = dest.strip_prefix("media:").unwrap_or(dest);
        let (to, id) = match rest.split_once('/') {
            Some((to, id)) => (to.to_owned(), id),
            None => match self.kind().upload_targets()[..] {
                [only] => (only.to_owned(), rest),
                [] => return Err((line, "this field can't hold files".into())),
                ref several => {
                    return Err((
                        line,
                        format!(
                            "name the collection, as media:<collection>/<id>; one of: {}",
                            several.join(", ")
                        ),
                    ));
                }
            },
        };
        if to.is_empty() || id.is_empty() {
            return Err((
                line,
                format!("expected media:<id> or media:<collection>/<id>, not `{dest}`"),
            ));
        }
        Ok((to, id.to_owned()))
    }

    /// A directive's line: a block, a reference, or the end of a block's text.
    fn directive(&mut self, line: usize) -> Result<(), Refusal> {
        let at = self
            .directives
            .remove(&line)
            .expect("seen at the heading's start");
        let end = self.starts.get(line).copied().unwrap_or(self.src.len());
        let text = self.src[at..end].trim_end();
        let colons = text.len() - text.trim_start_matches(':').len();
        let rest = &text[colons..];
        // An upload node is named by its file, as an image is.
        let name_end = match rest.starts_with("media:") {
            true => rest.find('{').unwrap_or(rest.len()),
            false => rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
                .unwrap_or(rest.len()),
        };
        let (name, attrs) = rest.split_at(name_end);
        let malformed = || {
            (
                line,
                format!("expected a directive like `::name{{key=\"value\"}}`, not `{text}`"),
            )
        };
        let attrs = match attrs {
            "" => Vec::new(),
            _ => attributes(attrs).ok_or_else(malformed)?,
        };
        if name.is_empty() {
            return match (colons, attrs.is_empty()) {
                (3.., true) => self.close_body(colons, line),
                _ => Err(malformed()),
            };
        }
        if name == "ref" {
            if colons != 2 {
                return Err((line, "`::ref` stands alone; it holds nothing".into()));
            }
            let get = |k: &str| attrs.iter().find(|(key, _)| key == k).map(|(_, v)| v);
            let (Some(to), Some(slug), 2) = (get("collection"), get("slug"), attrs.len()) else {
                return Err((line, "`::ref` takes a collection and a slug".into()));
            };
            let mut n = node("relationship", line);
            n.insert(
                "attrs".into(),
                json!({"relationTo": to, "slug": slug, "line": line}),
            );
            return self.push(n);
        }
        // In files mode, a directive naming a local file (`::media:../media/a.png{…}`) is
        // read as an image naming one is, its path's bytes kept for content push to write
        // the upload over: anything after `media:` that isn't a file this field holds.
        let local = match name.strip_prefix("media:") {
            Some(dest) if self.files && !self.names_file(dest) => {
                let start = at + colons + "media:".len();
                Some((dest.to_owned(), [start, start + dest.len()]))
            }
            _ => None,
        };
        let file = match (name.starts_with("media:"), &local) {
            (true, Some((dest, _))) => Some((self.folder_target(dest, line)?, String::new())),
            (true, None) => Some(self.file(name, line)?),
            (false, _) => None,
        };
        // A collection the field holds no files from is the validator's to refuse, as for
        // an image; its attributes are read as text meanwhile.
        let defs = match &file {
            Some((to, _)) => self.kind().upload_node(to).map_or(&[][..], |n| &n.fields),
            None => match self.kind().block(name) {
                Some(block) => &block.fields,
                None => {
                    return Err((
                        line,
                        format!("unknown directive `{}{name}`", ":".repeat(colons)),
                    ));
                }
            },
        };
        let mut fields = Map::new();
        for (key, value) in attrs {
            let field = defs.iter().find(|f| f.name == key);
            let value = match field {
                // Written as JSON whatever it holds, so a string reads back as a string.
                Some(f) if matches!(f.kind, FieldKind::Json) => {
                    match serde_json::from_str(&value) {
                        Ok(v) => v,
                        Err(_) => {
                            return Err((
                                line,
                                format!(
                                    "`{key}` holds JSON, so its value must be JSON, like `\\\"text\\\"` or `30`"
                                ),
                            ));
                        }
                    }
                }
                Some(f) if !takes_text(&f.kind) => {
                    let mut value = serde_json::from_str(&value).unwrap_or(Value::String(value));
                    // A local file comes only from an image, with its line and alt text.
                    let mut written = false;
                    if self.files {
                        local_files_mut(&mut value, &f.kind, &mut |_, _| written = true);
                    }
                    if written {
                        return Err((
                            line,
                            format!(
                                "`{key}` holds an upload node naming a local file; \
                                 write it as an image, ![alt](path)"
                            ),
                        ));
                    }
                    value
                }
                _ => Value::String(value),
            };
            fields.insert(key, value);
        }
        if colons == 2 {
            let mut n = field_node(name, file, fields, line);
            if let (Some((path, span)), Some(Value::Object(a))) = (local, n.get_mut("attrs")) {
                a.remove("value");
                a.insert("path".into(), path.into());
                a.insert("alt".into(), "".into());
                a.insert("line".into(), line.into());
                a.insert("span".into(), json!(span));
                a.insert("directive".into(), true.into());
            }
            return self.push(n);
        }
        if local.is_some() {
            return Err((
                line,
                "a local file's directive stands alone: `::media:<path>{…}`".into(),
            ));
        }
        let texts: Vec<&Field> = defs
            .iter()
            .filter(|f| matches!(f.kind, FieldKind::RichText { .. }))
            .collect();
        let text = match texts[..] {
            [f] => Some(f),
            _ => None,
        };
        if let Some(f) = text.filter(|f| fields.contains_key(&f.name)) {
            return Err((
                line,
                format!(
                    "`{}` is the text inside `{}{name}`; it can't be an attribute too",
                    f.name,
                    ":".repeat(colons)
                ),
            ));
        }
        self.open(
            line,
            Open::Body {
                colons,
                name: name.to_owned(),
                file,
                fields,
                text,
            },
        )
    }

    /// The line closing the innermost block's text, which has as many colons as it opened
    /// with, so a nested block's closing line can't be taken for its outer one's.
    fn close_body(&mut self, colons: usize, line: usize) -> Result<(), Refusal> {
        let shut = ":".repeat(colons);
        let frame = self.stack.pop().expect("the document is never closed");
        let Frame {
            line: opened,
            open:
                Open::Body {
                    colons: wanted,
                    name,
                    file,
                    mut fields,
                    text,
                },
            children,
        } = frame
        else {
            return Err((line, format!("`{shut}` closes nothing")));
        };
        if colons != wanted {
            return Err((
                line,
                format!(
                    "`{shut}` doesn't close `{}{name}` from line {opened}",
                    ":".repeat(wanted)
                ),
            ));
        }
        match text {
            Some(f) => {
                fields.insert(f.name.clone(), json!({"type": "doc", "content": children}));
            }
            None if !children.is_empty() => {
                return Err((
                    opened,
                    format!(
                        "`{name}` has no single rich text field to hold text; write it as `::{name}{{…}}`"
                    ),
                ));
            }
            None => {}
        }
        self.finish(field_node(&name, file, fields, opened));
        Ok(())
    }
}

/// A link mark's attributes: `doc:<collection>/<slug>` names a document by slug, as
/// `to_markdown` writes it; anything else is an `href`, checked by validation.
fn link(link_type: LinkType, dest: &str, line: usize) -> Result<Value, Refusal> {
    if let Some(rest) = dest.strip_prefix("doc:") {
        let Some((to, slug)) = rest
            .split_once('/')
            .filter(|(to, slug)| !to.is_empty() && !slug.is_empty())
        else {
            return Err((
                line,
                format!("expected doc:<collection>/<slug>, not `{dest}`"),
            ));
        };
        return Ok(json!({"doc": {"relationTo": to, "slug": slug, "line": line}}));
    }
    Ok(match link_type {
        LinkType::Email => json!({ "href": format!("mailto:{dest}") }),
        _ => json!({ "href": dest }),
    })
}

/// A block node of type `name`, or the upload node of `file`, holding `fields`.
fn field_node(
    name: &str,
    file: Option<(String, String)>,
    fields: Map<String, Value>,
    line: usize,
) -> Map<String, Value> {
    let (mut n, mut attrs) = match file {
        Some((to, id)) => (node("upload", line), json!({"relationTo": to, "value": id})),
        None => (node("block", line), json!({ "blockType": name })),
    };
    if !fields.is_empty() {
        attrs["fields"] = fields.into();
    }
    n.insert("attrs".into(), attrs);
    n
}

/// What a node holding blocks needs at least: an empty paragraph, if nothing else.
fn filled(mut children: Vec<Value>, line: usize) -> Vec<Value> {
    if children.is_empty() {
        children.push(node("paragraph", line).into());
    }
    children
}

/// A list's node, by its start and its items' task markers.
fn list(
    start: Option<u64>,
    tasks: &[Option<bool>],
    mut items: Vec<Value>,
    line: usize,
) -> Result<Map<String, Value>, Refusal> {
    let marked = tasks.iter().filter(|t| t.is_some()).count();
    let mut n = match (marked, start) {
        (0, None) => node("bulletList", line),
        (0, Some(start)) => {
            let mut n = node("orderedList", line);
            if start != 1 {
                n.insert("attrs".into(), json!({ "start": start }));
            }
            n
        }
        (_, Some(_)) => {
            return Err((
                line,
                "a task list can't be numbered; start its items with `- [ ]`".into(),
            ));
        }
        (m, None) if m < tasks.len() => {
            return Err((line, "a list can't mix task items with plain ones".into()));
        }
        _ => {
            for (item, checked) in items.iter_mut().zip(tasks) {
                item["type"] = "taskItem".into();
                item["attrs"] = json!({ "checked": checked });
            }
            node("taskList", line)
        }
    };
    n.insert("content".into(), items.into());
    Ok(n)
}

/// Where a line's directive starts, past any quote markers, list markers and task boxes.
fn directive_at(line: &str) -> Option<usize> {
    let b = line.as_bytes();
    let skip = |mut i: usize| {
        while b.get(i).is_some_and(|c| b" \t>".contains(c)) {
            i += 1;
        }
        i
    };
    let mut i = skip(0);
    let mut listed = false;
    loop {
        // A list item's marker: `-`, `+` or `*`, or digits and `.` or `)`; after one, a task
        // box.
        let digits = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        let boxed = b.get(i) == Some(&b'[')
            && b.get(i + 1).is_some_and(|c| b" xX".contains(c))
            && b.get(i + 2) == Some(&b']');
        let marker = match b.get(i) {
            Some(b'-' | b'+' | b'*') => 1,
            _ if listed && boxed => 3,
            _ if (1..=9).contains(&digits)
                && b.get(i + digits).is_some_and(|c| b".)".contains(c)) =>
            {
                digits + 1
            }
            _ => 0,
        };
        match b.get(i + marker) {
            Some(b' ' | b'\t') if marker > 0 => i = skip(i + marker),
            _ => break,
        }
        listed = true;
    }
    b[i..].starts_with(b"::").then_some(i)
}

/// `{key="value" …}`: values double-quoted, with `\"`, `\n`, `\r` and a backslash before
/// each character body text escapes (`markdown_out::ESCAPED`: \ ` * _ [ ] < > ~ | & !), as
/// `to_markdown` writes them; one left bare reads as itself. `None` for anything else, or
/// a key given twice.
fn attributes(s: &str) -> Option<Vec<(String, String)>> {
    let mut chars = s.strip_prefix('{')?.chars().peekable();
    let mut out: Vec<(String, String)> = Vec::new();
    // Keys so far, so a repeat is found without scanning `out` each time.
    let mut seen = HashSet::new();
    loop {
        while chars.next_if(|c| *c == ' ' || *c == '\t').is_some() {}
        match chars.next()? {
            '}' => return chars.next().is_none().then_some(out),
            c if c.is_ascii_alphanumeric() || c == '_' => {
                let mut key = String::from(c);
                while let Some(c) = chars.next_if(|c| c.is_ascii_alphanumeric() || *c == '_') {
                    key.push(c);
                }
                if chars.next()? != '=' || chars.next()? != '"' {
                    return None;
                }
                let mut value = String::new();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => value.push(match chars.next()? {
                            'n' => '\n',
                            'r' => '\r',
                            c if c == '"' || super::markdown_out::ESCAPED.contains(c) => c,
                            _ => return None,
                        }),
                        c => value.push(c),
                    }
                }
                if !seen.insert(key.clone()) {
                    return None;
                }
                out.push((key, value));
            }
            _ => return None,
        }
    }
}

/// Whether a field of `kind` stores a string, so its attribute is kept as written; any
/// other is read as the JSON `to_markdown` wrote (`30`, `true`, `{…}`).
fn takes_text(kind: &FieldKind) -> bool {
    matches!(value_kind(kind), Some(ValueKind::Text | ValueKind::Date))
        && !kind.link().is_some_and(|l| l.relation_to.is_polymorphic())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{A1, P1, no_file};
    use super::super::{RenderCtx, to_markdown};
    use super::*;
    use crate::schema::Field;
    use serde_json::json;

    /// A `body` field linking to posts and authors, with a `callout` block holding text
    /// (which may hold an `aside`, which holds text in turn) and a `video` block.
    fn body() -> Field {
        serde_json::from_value(json!({"name": "body", "type": "richText",
            "relationTo": ["posts", "authors"], "blocks": [
            {"slug": "callout", "fields": [
                {"name": "kind", "type": "text"},
                {"name": "body", "type": "richText", "relationTo": ["posts"], "blocks": [
                    {"slug": "aside", "fields": [{"name": "text", "type": "richText"}]}
                ]}
            ]},
            {"slug": "video", "fields": [
                {"name": "url", "type": "text", "required": true},
                {"name": "start", "type": "number"},
                {"name": "autoplay", "type": "boolean"},
                {"name": "meta", "type": "json"}
            ]}
        ]}))
        .unwrap()
    }

    fn convert(src: &str) -> Value {
        match from_markdown(src, &body().kind) {
            Ok(doc) => doc,
            Err(e) => panic!("{src}: {e:?}"),
        }
    }

    fn t(s: &str) -> Value {
        json!({"type": "text", "text": s})
    }

    fn marked(s: &str, marks: Value) -> Value {
        json!({"type": "text", "text": s, "marks": marks})
    }

    fn code(s: &str) -> Value {
        marked(s, json!([{"type": "code"}]))
    }

    fn para(content: Value) -> Value {
        json!({"type": "paragraph", "content": content})
    }

    fn heading(level: u8, s: &str) -> Value {
        json!({"type": "heading", "attrs": {"level": level}, "content": [t(s)]})
    }

    fn item(kind: &str, content: Value) -> Value {
        json!({"type": kind, "content": content})
    }

    fn task(checked: bool, content: Value) -> Value {
        json!({"type": "taskItem", "attrs": {"checked": checked}, "content": content})
    }

    fn doc(content: Value) -> Value {
        json!({"type": "doc", "content": content})
    }

    #[test]
    fn markdown_converts_real_posts() {
        let cell = |kind: &str, content: Value| json!({"type": kind, "content": [para(content)]});
        let guide = concat!(
            "# Getting started\n",
            "\n",
            "Install the **CLI** with `cargo`, then read [the docs](https://example.com/docs)\n",
            "or [the intro](doc:posts/intro).\n",
            "\n",
            "```sh\n",
            "cargo install tachyon\n",
            "```\n",
            "\n",
            "| Command | What it does |\n",
            "| --- | --- |\n",
            "| `migrate` | Applies *pending* migrations |\n",
            "| `serve` | Starts the server |\n",
            "\n",
            "1. Run it.\n",
            "2. Check the log:\n",
            "\n",
            "   ```text\n",
            "   ready on :3000\n",
            "   ```\n",
        );
        assert_eq!(
            convert(guide),
            doc(json!([
                heading(1, "Getting started"),
                para(json!([
                    t("Install the "),
                    marked("CLI", json!([{"type": "bold"}])),
                    t(" with "),
                    code("cargo"),
                    t(", then read "),
                    marked("the docs", json!([{"type": "link", "attrs": {"href": "https://example.com/docs"}}])),
                    t(" or "),
                    marked("the intro", json!([{"type": "link", "attrs": {
                        "doc": {"relationTo": "posts", "slug": "intro", "line": 4}
                    }}])),
                    t(".")
                ])),
                {"type": "codeBlock", "attrs": {"language": "sh"}, "content": [t("cargo install tachyon")]},
                {"type": "table", "content": [
                    {"type": "tableRow", "content": [
                        cell("tableHeader", json!([t("Command")])),
                        cell("tableHeader", json!([t("What it does")]))
                    ]},
                    {"type": "tableRow", "content": [
                        cell("tableCell", json!([code("migrate")])),
                        cell("tableCell", json!([
                            t("Applies "), marked("pending", json!([{"type": "italic"}])), t(" migrations")
                        ]))
                    ]},
                    {"type": "tableRow", "content": [
                        cell("tableCell", json!([code("serve")])),
                        cell("tableCell", json!([t("Starts the server")]))
                    ]}
                ]},
                {"type": "orderedList", "content": [
                    item("listItem", json!([para(json!([t("Run it.")]))])),
                    item("listItem", json!([
                        para(json!([t("Check the log:")])),
                        {"type": "codeBlock", "attrs": {"language": "text"}, "content": [t("ready on :3000")]}
                    ]))
                ]}
            ]))
        );

        let page = concat!(
            "## Why it exists\n",
            "\n",
            "> Writing should feel like *writing*.\n",
            "\n",
            ":::callout{kind=\"warning\"}\n",
            "Back up first. See [the guide](doc:posts/backups).\n",
            "\n",
            "- one\n",
            "- two\n",
            ":::\n",
            "\n",
            "::video{url=\"https://example.com/v.mp4\" start=\"30\" autoplay=\"true\"}\n",
            "\n",
            "Watch it <u>twice</u>, then ~~skip~~ read on:\n",
            "\n",
            "::ref{collection=\"authors\" slug=\"ann\"}\n",
            "\n",
            "---\n",
        );
        assert_eq!(
            convert(page),
            doc(json!([
                heading(2, "Why it exists"),
                {"type": "blockquote", "content": [para(json!([
                    t("Writing should feel like "), marked("writing", json!([{"type": "italic"}])), t(".")
                ]))]},
                {"type": "block", "attrs": {"blockType": "callout", "fields": {
                    "kind": "warning",
                    "body": doc(json!([
                        para(json!([
                            t("Back up first. See "),
                            marked("the guide", json!([{"type": "link", "attrs": {
                                "doc": {"relationTo": "posts", "slug": "backups", "line": 6}
                            }}])),
                            t(".")
                        ])),
                        {"type": "bulletList", "content": [
                            item("listItem", json!([para(json!([t("one")]))])),
                            item("listItem", json!([para(json!([t("two")]))]))
                        ]}
                    ]))
                }}},
                {"type": "block", "attrs": {"blockType": "video", "fields": {
                    "url": "https://example.com/v.mp4", "start": 30, "autoplay": true
                }}},
                para(json!([
                    t("Watch it "),
                    marked("twice", json!([{"type": "underline"}])),
                    t(", then "),
                    marked("skip", json!([{"type": "strike"}])),
                    t(" read on:")
                ])),
                {"type": "relationship", "attrs": {"relationTo": "authors", "slug": "ann", "line": 16}},
                {"type": "horizontalRule"}
            ]))
        );

        let changelog = concat!(
            "## v0.2.0\n",
            "\n",
            "- [x] Rich text\n",
            "- [ ] Media library\n",
            "  - [ ] Image resizing\n",
            "\n",
            "### Fixed\n",
            "\n",
            "* Links to `mailto:` addresses work\\\n",
            "  again.\n",
            "* Tables keep their header row.\n",
        );
        assert_eq!(
            convert(changelog),
            doc(json!([
                heading(2, "v0.2.0"),
                {"type": "taskList", "content": [
                    task(true, json!([para(json!([t("Rich text")]))])),
                    task(false, json!([
                        para(json!([t("Media library")])),
                        {"type": "taskList", "content": [
                            task(false, json!([para(json!([t("Image resizing")]))]))
                        ]}
                    ]))
                ]},
                heading(3, "Fixed"),
                {"type": "bulletList", "content": [
                    item("listItem", json!([para(json!([
                        t("Links to "), code("mailto:"), t(" addresses work"),
                        {"type": "hardBreak"}, t("again.")
                    ]))])),
                    item("listItem", json!([para(json!([t("Tables keep their header row.")]))]))
                ]}
            ]))
        );
    }

    #[test]
    fn ten_digits_and_a_dot_are_text_not_a_list_before_a_directive() {
        // A list number has nine digits at most, so this isn't an item: the line is a
        // paragraph and its `::video{…}` is text, not a directive in a list.
        let src = "1234567890. ::video{url=\"x\"}";
        assert_eq!(
            from_markdown(src, &body().kind),
            Ok(doc(json!([para(json!([t(src)]))])))
        );
    }

    #[test]
    fn markdown_refuses_with_line_numbers() {
        let html = "raw HTML isn't allowed; the only tags are <u>…</u> and <br>";
        let scheme = "links must start with http://, https://, mailto:, tel:, / or #";
        let bold_only: Field = serde_json::from_value(
            json!({"name": "body", "type": "richText", "features": ["bold"]}),
        )
        .unwrap();
        let b = body();
        let deep_quote = format!("{} deep", ">".repeat(40));
        let deep_list = format!("{}deep", "- ".repeat(40));
        let rules = "---\n".repeat(50_001);
        let huge_quote = ">".repeat(1_000_000);
        let cases: Vec<(&Field, &str, &str, String)> = vec![
            (&b, "Hello\n\n<div>hi</div>", "", format!("line 3: {html}")),
            (&b, "a <span>b</span>", "", format!("line 1: {html}")),
            (&b, "<u>open", "", "line 1: `<u>` is never closed".into()),
            // A slug is never looked up with a NUL in it (W1-R43).
            (
                &b,
                "a\n\n::ref{collection=\"posts\" slug=\"a\u{0}\"}",
                "content.1.attrs.slug",
                "line 3: must not contain the NUL character".into(),
            ),
            (
                &b,
                "[a](<doc:posts/\u{0}>)",
                "content.0.content.0.marks.0.attrs.doc.slug",
                "line 1: must not contain the NUL character".into(),
            ),
            (&b, "shut</u>", "", "line 1: `</u>` closes nothing".into()),
            (&b, "<u>a <u>b</u></u>", "", "line 1: `underline` is applied twice".into()),
            (&b, "*a _b *c* d_ e*", "", "line 1: `italic` is applied twice".into()),
            (
                &b,
                "text\n\n![cat](/cat.png)",
                "",
                "line 3: images must be media:<id>; `tachyon content push` uploads local paths".into(),
            ),
            (
                &b,
                "::video{url=nope}",
                "",
                "line 1: expected a directive like `::name{key=\"value\"}`, not `::video{url=nope}`"
                    .into(),
            ),
            (
                &b,
                "::video{url=\"a\" url=\"b\"}",
                "",
                "line 1: expected a directive like `::name{key=\"value\"}`, not `::video{url=\"a\" url=\"b\"}`"
                    .into(),
            ),
            (&b, "::embed{}", "", "line 1: unknown directive `::embed`".into()),
            (
                &b,
                "intro\n\n:::callout\ntext",
                "",
                "line 3: `:::callout` is never closed".into(),
            ),
            (
                &b,
                "- item\n  :::callout\n  inside\n\nafter",
                "",
                "line 2: `:::callout` is never closed".into(),
            ),
            (&b, "a\n\n:::", "", "line 3: `:::` closes nothing".into()),
            (
                &b,
                "::::callout\n:::aside\nx\n::::",
                "",
                "line 4: `::::` doesn't close `:::aside` from line 2".into(),
            ),
            (
                &b,
                ":::ref{collection=\"posts\" slug=\"a\"}\n:::",
                "",
                "line 1: `::ref` stands alone; it holds nothing".into(),
            ),
            (
                &b,
                "::ref{collection=\"posts\"}",
                "",
                "line 1: `::ref` takes a collection and a slug".into(),
            ),
            (
                &b,
                ":::video{url=\"x\"}\ntext\n:::",
                "",
                "line 1: `video` has no single rich text field to hold text; write it as `::video{…}`"
                    .into(),
            ),
            (
                &b,
                ":::callout{body=\"x\"}\n:::",
                "",
                "line 1: `body` is the text inside `:::callout`; it can't be an attribute too".into(),
            ),
            (
                &b,
                "text\n    ::video{url=\"x\"}",
                "",
                "line 2: a directive must start its own line, indented less than four spaces"
                    .into(),
            ),
            // #49: the directive sits inside a task item, so it never reaches the parser
            // as a block; the message names the list rather than claiming the line isn't
            // the directive's own.
            (
                &b,
                "- [ ] ::video{url=\"x\"}",
                "",
                "line 1: a directive can't sit inside a list item; put it on its own line, outside the list".into(),
            ),
            (
                &b,
                "* [x] ::video{url=\"x\"}",
                "",
                "line 1: a directive can't sit inside a list item; put it on its own line, outside the list".into(),
            ),
            // A list marker four spaces in doesn't start an item after a paragraph: the
            // line is the paragraph's, so the message is the indent's, not the list's.
            (
                &b,
                "text\n    - ::video{url=\"x\"}",
                "",
                "line 2: a directive must start its own line, indented less than four spaces"
                    .into(),
            ),
            // Four spaces in under an item is a nested item (here a task's): the list's
            // message.
            (
                &b,
                "- a\n    - [ ] ::video{url=\"x\"}",
                "",
                "line 2: a directive can't sit inside a list item; put it on its own line, outside the list".into(),
            ),
            (
                &b,
                "[x](doc:posts)",
                "",
                "line 1: expected doc:<collection>/<slug>, not `doc:posts`".into(),
            ),
            (
                &b,
                "[x](/a \"Title\")",
                "",
                "line 1: link titles aren't kept; leave out the quoted title".into(),
            ),
            (
                &b,
                "| a | b |\n|:--|---|\n| 1 | 2 |",
                "",
                "line 1: tables can't align columns; leave the colons out of the line under the header"
                    .into(),
            ),
            (
                &b,
                "- [ ] a\n- b",
                "",
                "line 1: a list can't mix task items with plain ones".into(),
            ),
            (
                &b,
                "1. [ ] a",
                "",
                "line 1: a task list can't be numbered; start its items with `- [ ]`".into(),
            ),
            (&b, &deep_quote, "", "line 1: nests more than 32 levels deep".into()),
            (&b, &deep_list, "", "line 1: nests more than 32 levels deep".into()),
            (&b, &huge_quote, "", "line 1: nests more than 32 levels deep".into()),
            (&b, &rules, "", "line 50001: holds more than 50000 nodes".into()),
            // A lone `\r` ends a line, as in CommonMark.
            (
                &b,
                "a\r\r[x](ftp://a)",
                "content.1.content.0.marks.0.attrs.href",
                format!("line 3: {scheme}"),
            ),
            (&b, "a\r::embed{}", "", "line 2: unknown directive `::embed`".into()),
            (
                &b,
                "::video{url=\"x\" meta=\"{oops\"}",
                "",
                "line 1: `meta` holds JSON, so its value must be JSON, like `\\\"text\\\"` or `30`"
                    .into(),
            ),
            // The validator's refusals, at the node, on its line.
            (
                &bold_only,
                "Fine\n\n## Heading",
                "content.1",
                "line 3: the `heading` feature isn't turned on for this field".into(),
            ),
            (
                &bold_only,
                "Fine *really*",
                "content.0.content.1.marks.0",
                "line 1: the `italic` feature isn't turned on for this field".into(),
            ),
            (
                &b,
                "one\n\n[x](javascript:alert(1))",
                "content.1.content.0.marks.0.attrs.href",
                format!("line 3: {scheme}"),
            ),
            (
                &b,
                "::video{start=\"3\"}",
                "content.0.attrs.fields.url",
                "line 1: is required".into(),
            ),
            (
                &b,
                "::video{url=\"x\" start=\"soon\"}",
                "content.0.attrs.fields.start",
                "line 1: expected a number".into(),
            ),
            (
                &b,
                "[x](doc:pages/home)",
                "content.0.content.0.marks.0.attrs.doc.relationTo",
                "line 1: can't link to `pages`; expected one of: posts, authors".into(),
            ),
            // Inside a block's text: its own field's rules, its own lines.
            (
                &b,
                ":::callout\nfine\n\n::video{url=\"x\"}\n:::",
                "",
                "line 4: unknown directive `::video`".into(),
            ),
            (
                &b,
                ":::callout\nsee [x](ftp://a)\n:::",
                "content.0.attrs.fields.body.content.0.content.1.marks.0.attrs.href",
                format!("line 2: {scheme}"),
            ),
            (
                &b,
                ":::callout\n[x](doc:authors/ann)\n:::",
                "content.0.attrs.fields.body.content.0.content.0.marks.0.attrs.doc.relationTo",
                "line 2: can't link to `authors`; expected one of: posts".into(),
            ),
        ];
        for (field, src, path, message) in cases {
            let shown = src.chars().take(60).collect::<String>();
            assert_eq!(
                from_markdown(src, &field.kind),
                Err(vec![FieldError {
                    path: path.into(),
                    message
                }]),
                "{shown}"
            );
        }
    }

    /// A json field's value is data: one shaped like rich text, slugs and `line` keys
    /// included, is never walked, looked up or rewritten (W1-R44).
    #[test]
    fn markdown_json_values_are_data() {
        let kind = body().kind;
        let meta = r#"{"type":"doc","content":[{"type":"relationship","line":7,"attrs":{"relationTo":"posts","slug":"nope","line":3}},{"type":"paragraph","content":[{"type":"text","text":"x","marks":[{"type":"link","attrs":{"doc":{"relationTo":"posts","slug":"nope"}}}]}]}]}"#;
        let src = format!(
            "::video{{url=\"a\" meta=\"{}\"}}",
            meta.replace('"', "\\\"")
        );
        let mut doc = from_markdown(&src, &kind).unwrap();
        let stored = &doc["content"][0]["attrs"]["fields"]["meta"];
        assert_eq!(*stored, serde_json::from_str::<Value>(meta).unwrap());
        let mut seen = Vec::new();
        slug_refs_mut(&mut doc, &kind, &mut |at, _| seen.push(at.to_owned()));
        assert_eq!(seen, Vec::<String>::new());
    }

    /// A relative link in files mode keeps its line, for content push to judge.
    #[test]
    fn relative_links_keep_their_line_in_files_mode() {
        let kind = files(json!({"media": {}})).kind;
        let src = "[a](./a.pdf) [b](#b) [c](/c) [d](https://d.example)\n\n:::callout\n[e](e%20f.pdf)\n:::\n\n[g](mailto:g@example.com)";
        let doc = from_markdown_with_files(src, &kind).unwrap();
        assert_eq!(
            local_links(&doc, &kind),
            [("./a.pdf".to_owned(), 1), ("e%20f.pdf".to_owned(), 4)]
        );
        assert_eq!(
            doc.pointer("/content/0/content/0/marks/0/attrs"),
            Some(&json!({"href": "./a.pdf", "line": 1}))
        );
        // The server refuses them, as before.
        let scheme = "links must start with http://, https://, mailto:, tel:, / or #";
        let refused = from_markdown("[a](./a.pdf)", &kind).unwrap_err();
        assert_eq!(refused[0].message, format!("line 1: {scheme}"));
        // A scheme the check refuses is refused in files mode too.
        for href in ["javascript:x", "x:y"] {
            let refused = from_markdown_with_files(&format!("[a]({href})"), &kind).unwrap_err();
            assert_eq!(refused[0].message, format!("line 1: {scheme}"), "{href}");
        }
    }

    /// What content push reads: an image naming a local file keeps its path as written and
    /// its alt text, for the CLI to upload; `media:` and URLs read as the server reads them.
    #[test]
    fn local_images_keep_path_and_alt() {
        use super::super::tests::M1;
        let kind = files(json!({"media": {}})).kind;
        let local = |path: &str, alt: &str, line: u64, span: [usize; 2]| json!({"type": "upload", "attrs": {"path": path, "alt": alt, "line": line, "span": span}});
        let src = "text\n\n![A *big* `cat`](<../img/My Cat.png>)\n\n![](C:/a.png)";
        let doc = from_markdown_with_files(src, &kind);
        let (cat, a) = ("![A *big* `cat`](<../img/My Cat.png>)", "![](C:/a.png)");
        let span = |image: &str| {
            let at = src.find(image).unwrap();
            [at, at + image.len()]
        };
        assert_eq!(
            doc.as_ref().map(|d| &d["content"]),
            Ok(&json!([
                {"type": "paragraph", "content": [{"type": "text", "text": "text"}]},
                local("../img/My Cat.png", "A big cat", 3, span(cat)),
                local("C:/a.png", "", 5, span(a)),
            ]))
        );
        // In a list item, as in a paragraph of its own; a reference image spans its use.
        assert_eq!(
            from_markdown_with_files("- ![x](a.png)", &kind)
                .unwrap()
                .pointer("/content/0/content/0/content/0"),
            Some(&local("a.png", "x", 1, [2, 13]))
        );
        assert_eq!(
            from_markdown_with_files("![x][a]\n\n[a]: b.png", &kind).unwrap()["content"][0],
            local("b.png", "x", 1, [0, 7])
        );
        assert_eq!(
            from_markdown_with_files(&format!("![x](media:{M1})"), &kind).unwrap()["content"][0],
            upload("media", M1)
        );
        let refused = |src: &str, kind: &FieldKind, message: &str| {
            assert_eq!(
                from_markdown_with_files(src, kind),
                Err(vec![FieldError {
                    path: String::new(),
                    message: message.into(),
                }]),
                "{src}"
            );
        };
        refused(
            "![x](https://x.example/a.png)",
            &kind,
            &format!("line 1: {URLS}"),
        );
        refused(
            "![x](./a.png)",
            &body().kind,
            "line 1: this field can't hold files",
        );
        refused(
            "a ![x](./a.png) b",
            &kind,
            "line 1: an image must stand alone in its paragraph, with a blank line around it",
        );
    }

    /// `from_markdown` is the server's: a local path stays refused, and a node holding one
    /// isn't rich text the server takes.
    #[test]
    fn the_server_still_refuses_local_paths() {
        let kind = files(json!({"media": {}})).kind;
        assert_eq!(
            from_markdown("![x](./a.png)", &kind),
            Err(vec![FieldError {
                path: String::new(),
                message: "line 1: images must be media:<id>; \
                          `tachyon content push` uploads local paths"
                    .into(),
            }])
        );
        let doc = from_markdown_with_files("![x](./a.png)", &kind).unwrap();
        assert!(
            super::super::validate(&doc, &kind, "body").is_err(),
            "{doc}"
        );
    }

    /// A hand-written upload node naming a local file, in a block's rich text attribute:
    /// the server refuses it as any unknown attribute, and content push won't take a path
    /// no image named.
    #[test]
    fn a_local_path_written_as_json_is_refused() {
        use super::super::tests::M1;
        let kind = files(json!({"media": {}})).kind;
        let text = json!({"type": "doc", "content": [{"type": "upload", "attrs":
            {"relationTo": "media", "value": M1, "path": "../../etc/passwd"}}]});
        let src = format!(
            "a\n\n::callout{{body=\"{}\"}}",
            text.to_string().replace('"', "\\\"")
        );
        let refused = |message: &str, path: &str| {
            Err(vec![FieldError {
                path: path.into(),
                message: message.into(),
            }])
        };
        assert_eq!(
            from_markdown(&src, &kind),
            refused(
                "line 3: unknown attribute `path`",
                "content.1.attrs.fields.body.content.0.attrs.path"
            )
        );
        assert_eq!(
            from_markdown_with_files(&src, &kind),
            refused(
                "line 3: `body` holds an upload node naming a local file; \
                 write it as an image, ![alt](path)",
                ""
            )
        );
    }

    #[test]
    fn a_media_directive_naming_a_path_is_a_local_file_in_files_mode() {
        use super::super::tests::M1;
        let body = json!({"name": "body", "type": "richText", "relationTo": ["media", "photos"],
        "upload": {"collections": {
            "media": {"fields": [{"name": "caption", "type": "text"}]},
            "photos": {"fields": [{"name": "caption", "type": "text"}, {"name": "w", "type": "number"}]}
        }}});
        let kind = serde_json::from_value::<Field>(body).unwrap().kind;
        let src = "Intro.\n\n::media:../photos/b.png{caption=\"C\" w=\"3\"}\n";
        let doc = from_markdown_with_files(src, &kind).unwrap();
        let start = src.find("../photos").unwrap();
        assert_eq!(
            doc["content"][1],
            json!({"type": "upload", "attrs": {"path": "../photos/b.png", "alt": "", "line": 3,
                "span": [start, start + "../photos/b.png".len()], "directive": true,
                // Typed by the collection its folder names: `w` is a number in photos.
                "fields": {"caption": "C", "w": 3}}})
        );
        // A file this field holds by ID stays a reference, files mode or not.
        let by_id = format!("::media:media/{M1}{{caption=\"C\"}}\n");
        let held = from_markdown_with_files(&by_id, &kind).unwrap();
        assert_eq!(held, from_markdown(&by_id, &kind).unwrap());
        assert_eq!(held["content"][0]["attrs"]["value"], M1);
        // Only a directive of its own: a block form can't hold a local file.
        let block = ":::media:../photos/b.png\ntext\n:::\n";
        let refused = from_markdown_with_files(block, &kind).unwrap_err();
        assert!(
            refused[0]
                .message
                .contains("a local file's directive stands alone"),
            "{refused:?}"
        );
    }

    #[test]
    fn local_files_mut_visits_nested_blocks() {
        use super::super::tests::M1;
        // Every rich text here holds files from `media`, `aside` inside `callout`.
        let text = |name: &str, more: Value| {
            let mut f = json!({"name": name, "type": "richText", "relationTo": ["media"],
                "upload": {"collections": {"media": {}}}});
            f.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            f
        };
        let aside = json!({"slug": "aside", "fields": [text("text", json!({}))]});
        let callout = json!({"slug": "callout",
            "fields": [text("body", json!({"blocks": [aside]}))]});
        let body = text(
            "body",
            json!({"blocks": [callout],
            "upload": {"collections": {"media": {"fields": [text("note", json!({}))]}}}}),
        );
        let kind = serde_json::from_value::<Field>(body).unwrap().kind;
        let mut doc = from_markdown_with_files(
            &format!(
                "![a](a.png)\n\n![m](media:{M1})\n\n:::callout\ntext\n\n![b](./b.png)\n:::\n\n\
                 ::::callout\n:::aside\n![c](c.png)\n:::\n::::\n\n\
                 :::media:media/{M1}\n![d](d.png)\n:::"
            ),
            &kind,
        )
        .unwrap();
        let mut seen = Vec::new();
        local_files_mut(&mut doc, &kind, &mut |at, attrs| {
            seen.push((at.to_owned(), attrs["path"].clone(), attrs["line"].clone()));
            *attrs = json!({"relationTo": "media", "value": M1})
                .as_object()
                .unwrap()
                .clone();
        });
        let at = |at: &str, path: &str, line: u64| (at.to_owned(), json!(path), json!(line));
        assert_eq!(
            seen,
            [
                at("content.0.attrs", "a.png", 1),
                at("content.2.attrs.fields.body.content.1.attrs", "./b.png", 8),
                at(
                    "content.3.attrs.fields.body.content.0.attrs.fields.text.content.0.attrs",
                    "c.png",
                    13
                ),
                at("content.4.attrs.fields.note.content.0.attrs", "d.png", 18),
            ]
        );
        // Once each names its upload, the server takes it.
        assert_eq!(super::super::validate(&doc, &kind, "body"), Ok(()));
    }

    /// Each document named by slug, by its ID: as the API finds them.
    fn by_id(mut doc: Value) -> Value {
        slug_refs_mut(&mut doc, &body().kind, &mut |_, link| {
            let id = match link["slug"].as_str() {
                Some("intro") => P1,
                Some("ann") => A1,
                other => panic!("{other:?}"),
            };
            link.remove("slug");
            link.remove("line");
            link.insert("value".into(), id.into());
        });
        doc
    }

    #[test]
    fn markdown_round_trips() {
        let none = |_: &str, _: &Value| None;
        let slug = |to: &str, v: &Value| match (to, v.as_str()?) {
            ("posts", P1) => Some("intro".to_owned()),
            ("authors", A1) => Some("ann".to_owned()),
            _ => None,
        };
        let ctx = RenderCtx {
            link_url: &none,
            title: &none,
            slug: &slug,
            upload: &no_file,
        };
        let link = |s: &str, attrs: Value| marked(s, json!([{"type": "link", "attrs": attrs}]));
        let video = json!({"type": "block", "attrs": {"blockType": "video", "fields": {
            "url": "https://example.com/v.mp4", "start": 30, "autoplay": false
        }}});
        let callout = |kind: &str, body: Value| json!({"type": "block", "attrs": {"blockType": "callout", "fields": {"kind": kind, "body": body}}});
        let aside = json!({"type": "block", "attrs": {"blockType": "aside", "fields": {
            "text": doc(json!([para(json!([t("aside")]))]))
        }}});
        let cell = |kind: &str, content: Value| json!({"type": kind, "content": [para(content)]});
        let fixtures = [
            doc(json!([])),
            // Text that looks like Markdown stays text.
            doc(json!([
                para(json!([t("# not *a* [heading] <b> | & \\ ~x~ `y` _z_")])),
                para(json!([t("1. not a list")])),
                para(json!([t(":::not a directive")])),
                para(json!([t("- not a list either")])),
                para(json!([t("Wow!"), link("x", json!({"href": "/a"}))])),
            ])),
            // Marks, alone and together.
            doc(json!([para(json!([
                marked("b", json!([{"type": "bold"}])),
                t(" "),
                marked("i", json!([{"type": "italic"}])),
                t(" "),
                marked("both", json!([{"type": "bold"}, {"type": "italic"}])),
                t(" "),
                marked("gone", json!([{"type": "strike"}])),
                t(" "),
                marked("under", json!([{"type": "underline"}])),
                t(" "),
                code("a`b"),
                t(" "),
                link("(p)", json!({"href": "/a_(b)"})),
                t(" "),
                link("intro", json!({"doc": {"relationTo": "posts", "value": P1}})),
                t(" "),
                marked("bold link", json!([
                    {"type": "bold"}, {"type": "link", "attrs": {"href": "https://example.com/?q=1&r=2"}}
                ])),
                {"type": "hardBreak"},
                t("after a break")
            ]))])),
            // Marks that touch.
            doc(json!([para(json!([
                marked("b", json!([{"type": "bold"}])),
                marked("i", json!([{"type": "italic"}])),
                marked("s", json!([{"type": "strike"}])),
                code("c")
            ]))])),
            // Structure.
            doc(json!([
                heading(1, "One"),
                heading(3, "Three"),
                {"type": "bulletList", "content": [
                    item("listItem", json!([
                        para(json!([t("one")])),
                        {"type": "orderedList", "attrs": {"start": 3}, "content": [
                            item("listItem", json!([para(json!([t("three")]))])),
                            item("listItem", json!([para(json!([t("four")]))]))
                        ]}
                    ])),
                    item("listItem", json!([para(json!([t("two")])), para(json!([t("more")]))]))
                ]},
                {"type": "orderedList", "content": [item("listItem", json!([para(json!([t("first")]))]))]},
                {"type": "taskList", "content": [
                    task(true, json!([para(json!([t("done")]))])),
                    task(false, json!([
                        para(json!([t("to do")])),
                        {"type": "bulletList", "content": [item("listItem", json!([para(json!([t("sub")]))]))]}
                    ]))
                ]},
                {"type": "blockquote", "content": [
                    para(json!([t("quoted")])),
                    {"type": "bulletList", "content": [item("listItem", json!([para(json!([t("in a quote")]))]))]},
                    {"type": "blockquote", "content": [para(json!([t("deeper")]))]}
                ]},
                {"type": "horizontalRule"},
                {"type": "codeBlock", "attrs": {"language": "c++"}, "content": [t("a\n```\n:::callout\n::video{}\nb")]},
                {"type": "codeBlock"},
                {"type": "table", "content": [
                    {"type": "tableRow", "content": [cell("tableHeader", json!([t("a")])), cell("tableHeader", json!([t("b")]))]},
                    {"type": "tableRow", "content": [
                        cell("tableCell", json!([marked("x", json!([{"type": "bold"}]))])),
                        {"type": "tableCell", "content": [{"type": "paragraph"}]}
                    ]}
                ]}
            ])),
            // Blocks and references, at the top and inside other nodes.
            doc(json!([
                video.clone(),
                {"type": "relationship", "attrs": {"relationTo": "authors", "value": A1}},
                callout("say \"hi\"\r\nback\\slash", doc(json!([
                    para(json!([t("inside")])),
                    aside,
                    para(json!([link("intro", json!({"doc": {"relationTo": "posts", "value": P1}}))]))
                ]))),
                callout("empty", doc(json!([]))),
                {"type": "bulletList", "content": [item("listItem", json!([
                    para(json!([t("item")])),
                    callout("listed", doc(json!([para(json!([t("in a list")]))])))
                ]))]},
                {"type": "blockquote", "content": [video]}
            ])),
            // Line breaks inside text stay text, wherever the text is (W1-R28).
            doc(json!([
                para(json!([t(BROKEN)])),
                para(json!([t("\n"), marked(BROKEN, json!([{"type": "bold"}])), t("\r")])),
                para(json!([t("a"), {"type": "hardBreak"}, t("# b"), {"type": "hardBreak"}, t("::video{}")])),
                heading(2, BROKEN),
                {"type": "table", "content": [
                    {"type": "tableRow", "content": [cell("tableHeader", json!([t(BROKEN)]))]},
                    {"type": "tableRow", "content": [cell("tableCell", json!([t(BROKEN)]))]}
                ]}
            ])),
            // A json field keeps its value's type, a string that reads as JSON included.
            doc(json!([
                meta(json!("30")),
                meta(json!("true")),
                meta(json!(30)),
                meta(json!({"a": [1, "x"]})),
                // Shaped like rich text, but a json field's, so it's an attribute.
                meta(json!({"type": "doc", "content": []}))
            ])),
        ];
        let kind = body().kind;
        for fixture in fixtures {
            let markdown = to_markdown(&fixture, &kind, &ctx);
            let back = from_markdown(&markdown, &kind).map(by_id);
            assert_eq!(back, Ok(fixture), "{markdown}");
        }

        // Inline code can't hold a line break, so the code mark is split around it.
        let split = doc(json!([para(json!([code("a\nb\r\nc")]))]));
        let markdown = to_markdown(&split, &kind, &ctx);
        assert_eq!(markdown, "`a`&#10;`b`&#13;&#10;`c`");
        assert_eq!(
            from_markdown(&markdown, &kind),
            Ok(doc(json!([para(json!([
                code("a"),
                t("\n"),
                code("b"),
                t("\r\n"),
                code("c")
            ]))])))
        );
        // Spaces at a split span's ends stay inside it, padded so Markdown keeps them.
        let spaced = doc(json!([para(json!([code("a\n b \nc")]))]));
        let markdown = to_markdown(&spaced, &kind, &ctx);
        assert_eq!(markdown, "`a`&#10;`  b  `&#10;`c`");
        assert_eq!(
            from_markdown(&markdown, &kind),
            Ok(doc(json!([para(json!([
                code("a"),
                t("\n"),
                code(" b "),
                t("\n"),
                code("c")
            ]))])))
        );
    }

    /// A `body` holding files from `collections` (each of `media` and `docs` linkable),
    /// with a `callout` whose text holds files from `media` alone.
    fn files(collections: Value) -> Field {
        serde_json::from_value(json!({"name": "body", "type": "richText",
        "relationTo": ["posts", "media", "docs"], "upload": {"collections": collections},
        "blocks": [{"slug": "callout", "fields": [
            {"name": "body", "type": "richText", "relationTo": ["media"],
             "upload": {"collections": {"media": {}}}}
        ]}]}))
        .unwrap()
    }

    fn upload(to: &str, id: &str) -> Value {
        json!({"type": "upload", "attrs": {"relationTo": to, "value": id}})
    }

    #[test]
    fn markdown_round_trips_upload_nodes() {
        use super::super::tests::{M1, M2, media_file};
        let kind = files(json!({"media": {"fields": [{"name": "caption", "type": "text"}]}})).kind;
        let none = |_: &str, _: &Value| None;
        let ctx = RenderCtx {
            link_url: &none,
            title: &none,
            slug: &none,
            upload: &media_file,
        };
        let callout = |body: Value| json!({"type": "block", "attrs": {"blockType": "callout", "fields": {"body": body}}});
        let d = doc(json!([
            upload("media", M1),
            para(json!([t("between")])),
            {"type": "bulletList", "content": [{"type": "listItem", "content": [upload("media", M2)]}]},
            {"type": "blockquote", "content": [upload("media", M1)]},
            callout(doc(json!([upload("media", M2)])))
        ]));
        let markdown = to_markdown(&d, &kind, &ctx);
        assert_eq!(
            markdown,
            format!(
                concat!(
                    "![Cover](media:media/{m1})\n\n",
                    "between\n\n",
                    "- ![](media:media/{m2})\n\n",
                    "> ![Cover](media:media/{m1})\n\n",
                    ":::callout\n![](media:media/{m2})\n:::"
                ),
                m1 = M1,
                m2 = M2
            )
        );
        assert_eq!(from_markdown(&markdown, &kind), Ok(d));
        // The alt text is the file's, so what Markdown says of it is dropped.
        let read = from_markdown(&format!("![Anything *at* all](media:media/{M1})"), &kind);
        assert_eq!(read, Ok(doc(json!([upload("media", M1)]))));

        // A node with fields is a directive, named by its file; its one rich text field
        // is the text inside, and a file the caller can't read is left out whole (W1-R24).
        let kind = files(json!({"media": {"fields": [
            {"name": "caption", "type": "text"},
            {"name": "width", "type": "number"},
            {"name": "note", "type": "richText", "relationTo": ["media"],
             "upload": {"collections": {"media": {"fields": [{"name": "caption", "type": "text"}]}}}}
        ]}}))
        .kind;
        let file = |id: &str, fields: Value| json!({"type": "upload", "attrs": {"relationTo": "media", "value": id, "fields": fields}});
        let hidden = "0199d5c4-0000-7000-8000-0000000000ff";
        let d = doc(json!([
            file(M1, json!({"caption": "A \"quoted\"\nline <img src=x onerror=alert(1)> &amp; [x](javascript:alert(1)) !*_`~|\\", "width": 50})),
            {"type": "bulletList", "content": [{"type": "listItem", "content": [
                file(M2, json!({"note": doc(json!([
                    para(json!([t("in")])),
                    file(M1, json!({"caption": "inner"}))
                ]))}))
            ]}]},
            file(hidden, json!({"caption": "secret"}))
        ]));
        let markdown = to_markdown(&d, &kind, &ctx);
        assert_eq!(
            markdown,
            format!(
                concat!(
                    // Escaped as body text is, so a stock renderer shows no HTML or links.
                    "::media:media/{m1}{{caption=\"A \\\"quoted\\\"\\nline \\<img src=x onerror=alert(1)\\> \\&amp; \\[x\\](javascript:alert(1)) \\!\\*\\_\\`\\~\\|\\\\\" width=\"50\"}}\n\n",
                    "- :::media:media/{m2}\n",
                    "  in\n\n",
                    "  ::media:media/{m1}{{caption=\"inner\"}}\n",
                    "  :::"
                ),
                m1 = M1,
                m2 = M2
            )
        );
        let mut seen = d.clone();
        seen["content"].as_array_mut().unwrap().pop();
        assert_eq!(from_markdown(&markdown, &kind), Ok(seen));

        // A cell holds one line, where a directive can't go: an upload node alone in one is
        // its image, and its fields drop; beside other blocks it's its text (W1-R37, R39).
        let cell = |content: Value| {
            doc(json!([{"type": "table", "content": [
                {"type": "tableRow", "content": [{"type": "tableHeader", "content": [para(json!([t("h")]))]}]},
                {"type": "tableRow", "content": [{"type": "tableCell", "content": content}]}
            ]}]))
        };
        let captioned = cell(json!([file(M1, json!({"caption": "C"}))]));
        let markdown = to_markdown(&captioned, &kind, &ctx);
        assert_eq!(
            markdown,
            format!("| h |\n| --- |\n| ![Cover](media:media/{M1}) |")
        );
        assert_eq!(
            from_markdown(&markdown, &kind),
            Ok(cell(json!([upload("media", M1)])))
        );
        let beside = cell(json!([upload("media", M1), para(json!([t("x")]))]));
        assert_eq!(
            to_markdown(&beside, &kind, &ctx),
            "| h |\n| --- |\n| Cover<br>x |"
        );
        assert_eq!(
            to_markdown(&cell(json!([upload("media", hidden)])), &kind, &ctx),
            "| h |\n| --- |\n|  |"
        );
    }

    #[test]
    fn markdown_images_resolve_media_ids() {
        use super::super::tests::M1;
        let media = files(json!({"media": {}}));
        let both = files(json!({"media": {}, "docs": {}}));
        let read = |f: &Field, src: &str| from_markdown(src, &f.kind);
        // With one collection to hold files from, an ID alone names a file of it.
        for src in [
            format!("![x](media:{M1})"),
            format!("![x](media:media/{M1})"),
            format!("![a ![b](c) *d*](media:{M1})"),
        ] {
            assert_eq!(
                read(&media, &src),
                Ok(doc(json!([upload("media", M1)]))),
                "{src}"
            );
        }
        assert_eq!(
            read(&both, &format!("![x](media:docs/{M1})")),
            Ok(doc(json!([upload("docs", M1)])))
        );
        // A directive names its file as an image does.
        let captioned = files(json!({"media": {"fields": [{"name": "caption", "type": "text"}]}}));
        let with_caption = json!({"type": "upload", "attrs": {"relationTo": "media", "value": M1,
            "fields": {"caption": "C"}}});
        for src in [
            format!("::media:{M1}{{caption=\"C\"}}"),
            format!("- ::media:media/{M1}{{caption=\"C\"}}"),
        ] {
            let read = read(&captioned, &src).unwrap();
            let node = read
                .pointer("/content/0")
                .and_then(|n| n.pointer("/content/0/content/0").or(Some(n)));
            assert_eq!(node, Some(&with_caption), "{src}");
        }
        // A block's text holds files from its own field's collections.
        assert_eq!(
            read(&both, &format!(":::callout\n![x](media:{M1})\n:::"))
                .unwrap()
                .pointer("/content/0/attrs/fields/body/content/0"),
            Some(&upload("media", M1))
        );
        // In a table cell, a list item or a quote, as in a paragraph of its own.
        assert_eq!(
            read(&media, &format!("| ![x](media:{M1}) |\n| --- |"))
                .unwrap()
                .pointer("/content/0/content/0/content/0/content/0"),
            Some(&upload("media", M1))
        );
        let at = |path: &str, message: &str| {
            Err(vec![FieldError {
                path: path.into(),
                message: message.into(),
            }])
        };
        for (f, src, path, message) in [
            (
                &media,
                "![x](./a.png)".to_owned(),
                "",
                format!("line 1: {IMAGES}"),
            ),
            // A URL is named as one: it's never fetched.
            (
                &media,
                "a\n\n![x](https://x.example/a.png)".into(),
                "",
                format!("line 3: {URLS}"),
            ),
            (
                &media,
                "![x](//x.example/a.png)".into(),
                "",
                format!("line 1: {URLS}"),
            ),
            (
                &media,
                "![x](data:image/png;base64,AA==)".into(),
                "",
                format!("line 1: {URLS}"),
            ),
            (
                &media,
                "![x](C:/a.png)".into(),
                "",
                format!("line 1: {IMAGES}"),
            ),
            (
                &media,
                "![x](a.png)".into(),
                "",
                format!("line 1: {IMAGES}"),
            ),
            (
                &both,
                format!("![x](media:{M1})"),
                "",
                "line 1: name the collection, as media:<collection>/<id>; one of: docs, media"
                    .into(),
            ),
            (
                &body(),
                format!("![x](media:{M1})"),
                "",
                "line 1: this field can't hold files".into(),
            ),
            (
                &media,
                "![x](media:)".into(),
                "",
                "line 1: expected media:<id> or media:<collection>/<id>, not `media:`".into(),
            ),
            (
                &media,
                "![x](media:media/)".into(),
                "",
                "line 1: expected media:<id> or media:<collection>/<id>, not `media:media/`".into(),
            ),
            (
                &media,
                format!("![x](media:{M1} \"Title\")"),
                "",
                "line 1: image titles aren't kept; leave out the quoted title".into(),
            ),
            (
                &media,
                format!("see ![x](media:{M1})"),
                "",
                "line 1: an image must stand alone in its paragraph, with a blank line around it"
                    .into(),
            ),
            (
                &media,
                format!("![x](media:{M1})\n![y](media:{M1})"),
                "",
                "line 1: an image must stand alone in its paragraph, with a blank line around it"
                    .into(),
            ),
            (
                &media,
                format!("# ![x](media:{M1})"),
                "",
                "line 1: an image must stand alone in its paragraph, with a blank line around it"
                    .into(),
            ),
            (
                &media,
                format!("[![x](media:{M1})](/a)"),
                "",
                "line 1: an image can't be linked or marked; give it a paragraph of its own".into(),
            ),
            (
                &captioned,
                format!("::media:{M1}{{caption=C}}"),
                "",
                format!(
                    "line 1: expected a directive like `::name{{key=\"value\"}}`, not `::media:{M1}{{caption=C}}`"
                ),
            ),
            (
                &captioned,
                format!(":::media:media/{M1}\ntext\n:::"),
                "",
                format!(
                    "line 1: `media:media/{M1}` has no single rich text field to hold text; write it as `::media:media/{M1}{{…}}`"
                ),
            ),
            (
                &captioned,
                format!(":::media:media/{M1}\n"),
                "",
                format!("line 1: `:::media:media/{M1}` is never closed"),
            ),
            (
                &both,
                "::media:media{caption=\"C\"}".into(),
                "",
                "line 1: name the collection, as media:<collection>/<id>; one of: docs, media"
                    .into(),
            ),
            // The validator's refusals, at the node.
            (
                &captioned,
                format!("::media:media/{M1}{{nope=\"C\"}}"),
                "content.0.attrs.fields.nope",
                "line 1: unknown field".into(),
            ),
            (
                &captioned,
                format!("::media:posts/{M1}{{caption=\"C\"}}"),
                "content.0.attrs.relationTo",
                "line 1: can't hold files from `posts`; expected one of: media".into(),
            ),
            (
                &media,
                format!("![x](media:posts/{M1})"),
                "content.0.attrs.relationTo",
                "line 1: can't hold files from `posts`; expected one of: media".into(),
            ),
            (
                &media,
                format!("![x](media:pages/{M1})"),
                "content.0.attrs.relationTo",
                "line 1: can't link to `pages`; expected one of: posts, media, docs".into(),
            ),
            (
                &media,
                "a\n\n![x](media:nope)".into(),
                "content.1.attrs.value",
                "line 3: expected a document ID".into(),
            ),
        ] {
            assert_eq!(read(f, &src), at(path, &message), "{src}");
        }
    }

    /// Spaces and tabs at a line's end stay text, and never make a hard break (W1-R31).
    #[test]
    fn markdown_line_ends_keep_their_spaces() {
        let none = |_: &str, _: &Value| None;
        let ctx = RenderCtx {
            link_url: &none,
            title: &none,
            slug: &none,
            upload: &no_file,
        };
        let kind = body().kind;
        for end in [" ", "  ", "   ", "\t", " \t"] {
            let line = format!("b{end}");
            let cell = |kind: &str| json!({"type": kind, "content": [para(json!([t(&line)]))]});
            let fixture = doc(json!([
                para(json!([t(&line)])),
                para(json!([t(&line), {"type": "hardBreak"}, t("c")])),
                para(json!([t(&format!("{line}\nc"))])),
                para(json!([t(&format!("{line}\r\nc"))])),
                // Across nodes: the run and the break written by different text nodes.
                para(json!([marked(&line, json!([{"type": "bold"}])), t("\nc")])),
                para(json!([t(&line), marked("\nc", json!([{"type": "italic"}]))])),
                heading(2, &line),
                {"type": "table", "content": [
                    {"type": "tableRow", "content": [cell("tableHeader")]},
                    {"type": "tableRow", "content": [cell("tableCell")]}
                ]}
            ]));
            let markdown = to_markdown(&fixture, &kind, &ctx);
            assert_eq!(
                from_markdown(&markdown, &kind),
                Ok(fixture),
                "{end:?}\n{markdown}"
            );
        }
    }

    /// Spaces and tabs at a marked text's edges stay inside its mark (W1-R32).
    #[test]
    fn markdown_mark_edges_stay_inside() {
        let none = |_: &str, _: &Value| None;
        let ctx = RenderCtx {
            link_url: &none,
            title: &none,
            slug: &none,
            upload: &no_file,
        };
        let kind = body().kind;
        let marks = [
            json!([{"type": "bold"}]),
            json!([{"type": "italic"}]),
            json!([{"type": "strike"}]),
            json!([{"type": "underline"}]),
            json!([{"type": "link", "attrs": {"href": "/a"}}]),
            json!([{"type": "bold"}, {"type": "italic"}]),
        ];
        // The parser reads entity spaces inside delimiters as the mark's own text.
        assert_eq!(
            from_markdown("x **&#32;b&#9;** *&#32;*", &kind),
            Ok(doc(json!([para(json!([
                t("x "),
                marked(" b\t", json!([{"type": "bold"}])),
                t(" "),
                marked(" ", json!([{"type": "italic"}]))
            ]))])))
        );
        for m in marks {
            // A neighbour under other marks, or the two would read back as one node.
            let other = match m[0]["type"] == "strike" {
                true => json!([{"type": "underline"}]),
                false => json!([{"type": "strike"}]),
            };
            let fixture = doc(json!([
                para(json!([t("x"), marked(" b ", m.clone()), t("y")])),
                para(json!([marked("\tb\t", m.clone())])),
                para(json!([
                    marked("  b", m.clone()),
                    marked("c  ", other.clone())
                ])),
                para(json!([t("x"), marked(" ", m.clone()), t("y")])),
                para(json!([marked(" \t ", m.clone())])),
                // Punctuation inside a delimiter beside letters outside it.
                para(json!([t("x"), marked("&b!", m.clone()), t("y")])),
                para(json!([
                    t("1"),
                    marked("\u{2014}b\u{2014}", m.clone()),
                    t("2")
                ])),
            ]));
            let markdown = to_markdown(&fixture, &kind, &ctx);
            assert_eq!(
                from_markdown(&markdown, &kind),
                Ok(fixture),
                "{m}\n{markdown}"
            );
        }
    }

    /// Text nodes whose marks overlap, touch or differ read back as written (W1-R33).
    #[test]
    fn markdown_touching_marks_round_trip() {
        let none = |_: &str, _: &Value| None;
        let ctx = RenderCtx {
            link_url: &none,
            title: &none,
            slug: &none,
            upload: &no_file,
        };
        let kind = body().kind;
        let sets = [
            json!([]),
            json!([{"type": "bold"}]),
            json!([{"type": "italic"}]),
            json!([{"type": "strike"}]),
            json!([{"type": "underline"}]),
            json!([{"type": "code"}]),
            json!([{"type": "link", "attrs": {"href": "/a"}}]),
            json!([{"type": "bold"}, {"type": "italic"}]),
        ];
        let node = |text: &str, marks: &Value| match marks.as_array().unwrap().is_empty() {
            true => t(text),
            false => marked(text, marks.clone()),
        };
        // Adjacent text under the same marks reads back as one node.
        let merged = |nodes: Vec<Value>| {
            let mut out: Vec<Value> = Vec::new();
            for n in nodes {
                match out.last_mut() {
                    Some(last) if last.get("marks") == n.get("marks") => {
                        let joined = format!(
                            "{}{}",
                            last["text"].as_str().unwrap(),
                            n["text"].as_str().unwrap()
                        );
                        last["text"] = joined.into();
                    }
                    _ => out.push(n),
                }
            }
            para(Value::Array(out))
        };
        let joins = ["x", " ", "!"];
        for a in &sets {
            for b in &sets {
                let (mut fixture, mut expected) = (Vec::new(), Vec::new());
                for (ja, jb) in joins
                    .iter()
                    .flat_map(|ja| joins.iter().map(move |jb| (ja, jb)))
                {
                    let pair = vec![node(&format!("a{ja}"), a), node(&format!("{jb}b"), b)];
                    let around = vec![t("p"), pair[0].clone(), pair[1].clone(), t("q")];
                    fixture.push(para(Value::Array(pair.clone())));
                    expected.push(merged(pair));
                    fixture.push(para(Value::Array(around.clone())));
                    expected.push(merged(around));
                }
                let markdown = to_markdown(&doc(Value::Array(fixture)), &kind, &ctx);
                assert_eq!(
                    from_markdown(&markdown, &kind),
                    Ok(doc(Value::Array(expected))),
                    "{a} then {b}\n{markdown}"
                );
            }
        }
        // Three in a row, so a mark kept open across nodes nests with the others.
        for a in &sets {
            for b in &sets {
                let fixture: Vec<Value> = sets
                    .iter()
                    .map(|c| para(json!([node("a", a), node(" b!", b), node("c", c)])))
                    .collect();
                let expected: Vec<Value> = sets
                    .iter()
                    .map(|c| merged(vec![node("a", a), node(" b!", b), node("c", c)]))
                    .collect();
                let markdown = to_markdown(&doc(Value::Array(fixture)), &kind, &ctx);
                assert_eq!(
                    from_markdown(&markdown, &kind),
                    Ok(doc(Value::Array(expected))),
                    "{a} then {b}\n{markdown}"
                );
            }
        }
    }

    /// Links side by side, and marks around a hard break, read back as written.
    #[test]
    fn markdown_links_and_breaks_round_trip() {
        let none = |_: &str, _: &Value| None;
        let ctx = RenderCtx {
            link_url: &none,
            title: &none,
            slug: &none,
            upload: &no_file,
        };
        let kind = body().kind;
        let link = |href: &str| json!({"type": "link", "attrs": {"href": href}});
        let with = |marks: Vec<Value>| Value::Array(marks);
        let extras = [
            vec![],
            vec![json!({"type": "bold"})],
            vec![json!({"type": "italic"})],
            vec![json!({"type": "code"})],
        ];
        let joins = ["x", " ", "!"];
        let mut fixture = Vec::new();
        let mut expected = Vec::new();
        for ea in &extras {
            for eb in &extras {
                for ja in joins {
                    for jb in joins {
                        // Marks in the reader's order: bold, italic, link, code.
                        let marks = |e: &Vec<Value>, href: &str| {
                            let mut m: Vec<Value> =
                                e.iter().filter(|m| m["type"] != "code").cloned().collect();
                            m.push(link(href));
                            m.extend(e.iter().filter(|m| m["type"] == "code").cloned());
                            with(m)
                        };
                        let a = marked(&format!("a{ja}"), marks(ea, "/a"));
                        let b = marked(&format!("{jb}b"), marks(eb, "/b"));
                        fixture.push(para(json!([t("p"), a.clone(), b.clone(), t("q")])));
                        expected.push(para(json!([t("p"), a, b, t("q")])));
                        // The same href twice is one link.
                        let a = marked(&format!("a{ja}"), marks(ea, "/a"));
                        let b = marked(&format!("{jb}b"), marks(eb, "/a"));
                        fixture.push(para(json!([a.clone(), b.clone()])));
                        let same = ea == eb;
                        expected.push(match same {
                            true => para(json!([marked(&format!("a{ja}{jb}b"), marks(ea, "/a"))])),
                            false => para(json!([a, b])),
                        });
                    }
                }
            }
        }
        let br = json!({"type": "hardBreak"});
        let bold = json!([{"type": "bold"}]);
        let code = json!([{"type": "code"}]);
        let linked = json!([{"type": "link", "attrs": {"href": "/a"}}]);
        let bold_link = json!([{"type": "bold"}, {"type": "link", "attrs": {"href": "/a"}}]);
        for p in [
            // A mark open across the break.
            json!([marked("a", bold.clone()), br, marked("b", bold.clone())]),
            json!([marked("a ", bold.clone()), br, marked(" b", bold.clone())]),
            // Ending right before it, starting right after it.
            json!([t("x"), marked("a", bold.clone()), br, t("b")]),
            json!([t("a"), br, marked("b", bold.clone()), t("x")]),
            json!([
                marked("a!", bold.clone()),
                br,
                marked("!b", json!([{"type": "italic"}]))
            ]),
            // Code and links around it.
            json!([marked("a", code.clone()), br, marked("b", code.clone())]),
            json!([marked("a ", code.clone()), br, marked(" b", code)]),
            json!([marked("a", linked.clone()), br, marked("b", linked)]),
            json!([marked("a", bold_link.clone()), br, marked("b", bold_link)]),
        ] {
            fixture.push(para(p.clone()));
            expected.push(para(p));
        }
        let markdown = to_markdown(&doc(Value::Array(fixture)), &kind, &ctx);
        assert_eq!(
            from_markdown(&markdown, &kind),
            Ok(doc(Value::Array(expected))),
            "{markdown}"
        );
    }

    fn callout_of(content: Vec<Value>) -> Value {
        json!({"type": "block", "attrs": {"blockType": "callout", "fields": {"body": doc(Value::Array(content))}}})
    }

    fn bullets(items: Vec<Value>) -> Value {
        let items: Vec<Value> = items.into_iter().map(|c| item("listItem", c)).collect();
        json!({"type": "bulletList", "content": items})
    }

    fn tasks(first: Value) -> Value {
        json!({"type": "taskList", "content": [task(true, json!([first]))]})
    }

    /// Bullet lists `depth` deep, each item's only block the next list, the innermost
    /// item holding an empty paragraph; `after` adds items to the outermost list.
    fn nest(depth: usize, after: Vec<Value>) -> Value {
        let mut list = bullets(vec![json!([{"type": "paragraph"}])]);
        for _ in 1..depth {
            list = bullets(vec![json!([list])]);
        }
        let mut items = list["content"].as_array().unwrap().clone();
        items.extend(after.into_iter().map(|c| item("listItem", c)));
        json!({"type": "bulletList", "content": items})
    }

    fn video(url: &str) -> Value {
        json!({"type": "block", "attrs": {"blockType": "video", "fields": {"url": url}}})
    }

    /// The fuzz's known failures, each pinned (W1-R35, W1-R36, W1-R38).
    #[test]
    fn markdown_edge_cases_round_trip() {
        let none = |_: &str, _: &Value| None;
        let ctx = RenderCtx {
            link_url: &none,
            title: &none,
            slug: &none,
            upload: &no_file,
        };
        let kind = body().kind;
        let m = |types: &[&str]| -> Value {
            Value::Array(
                types
                    .iter()
                    .map(|t| match *t {
                        "link" => json!({"type": "link", "attrs": {"href": "/a"}}),
                        t => json!({"type": t}),
                    })
                    .collect(),
            )
        };
        let br = json!({"type": "hardBreak"});
        let empty = json!({"type": "paragraph"});
        let cell = |content: Value| {
            json!({"type": "table", "content": [
                {"type": "tableRow", "content": [{"type": "tableHeader", "content": [para(content.clone())]}]},
                {"type": "tableRow", "content": [{"type": "tableCell", "content": [para(content)]}]}
            ]})
        };
        let fixtures = [
            // F2: one run's fix mustn't strand another.
            para(json!([
                t("x"),
                marked("a", m(&["italic"])),
                marked("!b", m(&["italic", "strike"]))
            ])),
            para(json!([
                t("a"),
                marked("1", m(&["bold"])),
                marked("!", m(&["bold", "italic"]))
            ])),
            para(json!([
                t("x"),
                marked("a", m(&["bold"])),
                marked("!", m(&["bold", "italic"])),
                t("y")
            ])),
            // F3: only U+0020 is padding.
            para(json!([marked(" \u{a0} ", m(&["code"]))])),
            para(json!([marked(" \t ", m(&["code"]))])),
            // F4: neighbours outside ASCII.
            para(json!([t("cafe\u{301}"), marked("(x)", m(&["bold"]))])),
            para(json!([t("a\u{ad}"), marked("!", m(&["bold"]))])),
            para(json!([t("x"), marked("\u{24B6}", m(&["bold"])), t("y")])),
            para(json!([t("\u{200b}"), marked("!b", m(&["bold"]))])),
            // F1: no link reference definition.
            para(json!([marked("]:x", m(&["link", "code"]))])),
            para(json!([marked("]:", m(&["link", "code"]))])),
            json!({"type": "blockquote", "content": [para(json!([marked("]:x y", m(&["link", "code"])), t("z")]))]}),
            // Pipes in cells, in text, code and hrefs.
            cell(json!([
                marked("a|b", m(&["bold"])),
                marked("|", m(&["code"]))
            ])),
            cell(json!([marked("a|b", m(&["code"]))])),
            cell(json!([marked("a\\\\|b", m(&["code"]))])),
            cell(json!([marked(
                "a|b",
                json!([{"type": "link", "attrs": {"href": "/a|b"}}])
            )])),
            // A heading's trailing `#` run.
            heading(2, "C #"),
            heading(2, "C ##"),
            json!({"type": "heading", "attrs": {"level": 2}, "content": [t("a "), marked("#", m(&["bold"]))]}),
            // Hard breaks where `\` can't go (W1-R36).
            json!({"type": "heading", "attrs": {"level": 2}, "content": [t("a"), br, t("b")]}),
            cell(json!([t("a"), br, t("b")])),
            para(json!([t("a"), br])),
            para(json!([br, t("a")])),
            para(json!([br])),
            para(json!([t("a"), br, br, t("b")])),
            // N1: a break-only paragraph is never run into what follows it (W1-R38).
            callout_of(vec![para(json!([br]))]),
            callout_of(vec![para(json!([t("a")])), para(json!([br]))]),
            bullets(vec![json!([
                para(json!([br])),
                bullets(vec![json!([para(json!([t("x")]))])])
            ])]),
            bullets(vec![json!([
                para(json!([br])),
                json!({"type": "orderedList", "content": [
                    item("listItem", json!([para(json!([t("x")]))]))
                ]})
            ])]),
            // N2: entities in code are text, wherever whitespace sits.
            para(json!([marked(" &#10;", m(&["code"]))])),
            para(json!([marked("a\t&#13;", m(&["code"]))])),
            para(json!([marked("&#10;`", m(&["code"]))])),
            // N3: no link reference definition, whatever title might follow.
            para(json!([marked("]: x '", m(&["link", "code"])), br, t("'")])),
            bullets(vec![json!([para(json!([
                marked("]: x '", m(&["link", "code"])),
                br,
                t("'")
            ]))])]),
            // O1: a task item whose first block isn't a paragraph.
            tasks(json!({"type": "horizontalRule"})),
            tasks(json!({"type": "codeBlock", "content": [t("a")]})),
            tasks(json!({"type": "codeBlock", "content": [t("```:")]})),
            tasks(heading(3, "h")),
            tasks(
                json!({"type": "orderedList", "content": [item("listItem", json!([para(json!([t("a")]))]))]}),
            ),
            tasks(
                json!({"type": "table", "content": [{"type": "tableRow", "content": [
                    {"type": "tableHeader", "content": [para(json!([t("a")]))]}
                ]}]}),
            ),
            tasks(callout_of(vec![para(json!([t("a")]))])),
            tasks(video("<t>")),
            // O3: a rule opening a list item.
            bullets(vec![json!([{"type": "horizontalRule"}])]),
            // O4: directives behind several list markers, and a task box.
            bullets(vec![json!([bullets(vec![json!([video("u")])])])]),
            bullets(vec![json!([bullets(vec![json!([video("<t>")])])])]),
            tasks(json!({"type": "orderedList", "content": [
                item("listItem", json!([video("u")])),
                item("listItem", json!([video("v")]))
            ]})),
            // O5: a body opening with a list Markdown won't let interrupt a paragraph.
            callout_of(vec![
                json!({"type": "orderedList", "attrs": {"start": 2}, "content": [
                    item("listItem", json!([{"type": "codeBlock"}]))
                ]}),
            ]),
            // P1: the largest start, every number still nine digits or fewer (W1-R41).
            json!({"type": "orderedList", "attrs": {"start": 1_000_000}, "content": [
                item("listItem", json!([para(json!([t("a")]))])),
                item("listItem", json!([para(json!([t("b")]))]))
            ]}),
            // P2, P3 and R40: a container holding one empty paragraph keeps it (W1-R41).
            json!({"type": "blockquote", "content": [empty]}),
            json!({"type": "blockquote", "content": [{"type": "blockquote", "content": [empty]}]}),
            bullets(vec![json!([
                json!({"type": "blockquote", "content": [empty]})
            ])]),
            callout_of(vec![json!({"type": "blockquote", "content": [empty]})]),
            bullets(vec![json!([empty])]),
            bullets(vec![
                json!([empty]),
                json!([para(json!([t("a")]))]),
                json!([empty]),
            ]),
            json!({"type": "orderedList", "attrs": {"start": 3}, "content": [
                item("listItem", json!([empty])), item("listItem", json!([empty]))
            ]}),
            json!({"type": "taskList", "content": [task(false, json!([empty]))]}),
            json!({"type": "taskList", "content": [task(false, json!([empty])), task(true, json!([empty]))]}),
            json!({"type": "taskList", "content": [
                task(true, json!([empty])), task(false, json!([para(json!([t("a")]))]))
            ]}),
            // A nested list opening with an empty item, right under its paragraph.
            bullets(vec![json!([
                para(json!([t("a")])),
                bullets(vec![json!([empty])])
            ])]),
            bullets(vec![json!([
                para(json!([t("a")])),
                json!({"type": "taskList", "content": [task(false, json!([empty]))]})
            ])]),
            bullets(vec![json!([
                para(json!([t("a")])),
                json!({"type": "orderedList", "content": [item("listItem", json!([empty]))]})
            ])]),
            json!({"type": "blockquote", "content": [
                json!({"type": "taskList", "content": [task(true, json!([empty]))]})
            ]}),
            json!({"type": "table", "content": [
                {"type": "tableRow", "content": [
                    {"type": "tableHeader", "content": [empty]},
                    {"type": "tableHeader", "content": [para(json!([t("a")]))]}
                ]},
                {"type": "tableRow", "content": [
                    {"type": "tableCell", "content": [empty]},
                    {"type": "tableCell", "content": [empty]}
                ]}
            ]}),
            // I1: empty items nested three and four deep are a line of markers alone,
            // which mustn't read as a rule (W1-R43).
            nest(3, vec![]),
            nest(4, vec![]),
            nest(3, vec![json!([para(json!([t("a")]))])]),
            json!({"type": "blockquote", "content": [nest(3, vec![])]}),
            callout_of(vec![nest(3, vec![])]),
            json!({"type": "taskList", "content": [task(false, json!([nest(3, vec![])]))]}),
            json!({"type": "orderedList", "content": [item("listItem", json!([nest(3, vec![])]))]}),
            // Control characters at a line's ends.
            para(json!([t("a\u{b}")])),
            para(json!([t("\u{c}")])),
            para(json!([t("\u{c}# a")])),
        ];
        for fixture in fixtures {
            let d = doc(json!([fixture]));
            let markdown = to_markdown(&d, &kind, &ctx);
            assert_eq!(from_markdown(&markdown, &kind), Ok(d), "{markdown:?}");
        }
        // O2: lists side by side stay apart.
        let one = |kind: &str, text: &str| {
            let it = if kind == "taskList" {
                task(false, json!([para(json!([t(text)]))]))
            } else {
                item("listItem", json!([para(json!([t(text)]))]))
            };
            json!({"type": kind, "content": [it]})
        };
        for (a, b) in [
            ("bulletList", "bulletList"),
            ("orderedList", "orderedList"),
            ("taskList", "bulletList"),
            ("bulletList", "taskList"),
            ("taskList", "taskList"),
        ] {
            let d = doc(json!([one(a, "a"), one(b, "b"), one(a, "c")]));
            let markdown = to_markdown(&d, &kind, &ctx);
            assert_eq!(from_markdown(&markdown, &kind), Ok(d), "{markdown:?}");
        }
        // P2: an empty quote is written as its marker alone.
        let quote = doc(json!([{"type": "blockquote", "content": [{"type": "paragraph"}]}]));
        assert_eq!(to_markdown(&quote, &kind, &ctx), ">");
        // P1: a list numbered past the cap, or past nine digits, is refused (W1-R41).
        let numbered = |start: u64, items: usize| {
            let it = item("listItem", json!([para(json!([t("a")]))]));
            doc(
                json!([{"type": "orderedList", "attrs": {"start": start}, "content": vec![it; items]}]),
            )
        };
        for d in [
            numbered(1_000_000_000, 1),
            numbered(999_999_999, 2),
            numbered(1_000_001, 1),
        ] {
            let errors = super::super::validate(&d, &kind, "body").unwrap_err();
            assert_eq!(errors[0].path, "body.content.0.attrs.start");
        }
        // NUL beside a delimiter: refused, so its flanking never matters (W1-R41).
        let nul = doc(json!([para(json!([
            t("\u{0}"),
            marked(";", json!([{"type": "italic"}]))
        ]))]));
        let errors = super::super::validate(&nul, &kind, "body").unwrap_err();
        assert_eq!(
            (errors[0].path.as_str(), errors[0].message.as_str()),
            (
                "body.content.0.content.0.text",
                "must not contain the NUL character"
            )
        );
        // A directive behind a task box is refused, not kept as text: it fails closed.
        assert!(from_markdown("- [ ] ::video{url=\"a\"}", &kind).is_err());
        // I1: untrusted markers alone either read the same way twice or are refused.
        for src in [
            "- + -",
            "--\n* - +",
            "* + - +",
            "> - + -",
            "1. - +",
            "- [ ]\n  + - *",
        ] {
            if let Ok(d) = from_markdown(src, &kind) {
                let markdown = to_markdown(&d, &kind, &ctx);
                assert_eq!(
                    from_markdown(&markdown, &kind),
                    Ok(d),
                    "{src:?} -> {markdown:?}"
                );
            }
        }
        // Raw HTML other than `<u>` and `<br>` is still refused.
        for (src, ok) in [
            ("a<br>b", true),
            ("a<br/>b", true),
            ("a<br />b", true),
            ("a<BR>b", false),
            ("a<br class=\"x\">b", false),
            ("a</br>b", false),
            ("<br>", true),
        ] {
            assert_eq!(from_markdown(src, &kind).is_ok(), ok, "{src}");
        }
    }

    /// What Markdown can't say, written the documented way (W1-R37).
    #[test]
    fn markdown_documents_what_it_cannot_say() {
        let none = |_: &str, _: &Value| None;
        let ctx = RenderCtx {
            link_url: &none,
            title: &none,
            slug: &none,
            upload: &no_file,
        };
        let kind = body().kind;
        // A cell's blocks become one paragraph, with hard breaks between them.
        let table = |cell: Value| {
            doc(json!([{"type": "table", "content": [{"type": "tableRow", "content": [cell]}]}]))
        };
        let two = table(
            json!({"type": "tableHeader", "content": [para(json!([t("a")])), para(json!([t("b")]))]}),
        );
        let markdown = to_markdown(&two, &kind, &ctx);
        assert_eq!(markdown, "| a<br>b |\n| --- |");
        assert_eq!(
            from_markdown(&markdown, &kind),
            Ok(table(
                json!({"type": "tableHeader", "content": [para(json!([
                    t("a"), {"type": "hardBreak"}, t("b")
                ]))]})
            ))
        );
        // A cell holding one block that isn't a paragraph holds its text as one (W1-R39).
        let heading_cell = table(json!({"type": "tableHeader", "content": [heading(2, "a")]}));
        let code_cell = table(
            json!({"type": "tableHeader", "content": [{"type": "codeBlock", "content": [t("a")]}]}),
        );
        for cell in [heading_cell, code_cell] {
            let markdown = to_markdown(&cell, &kind, &ctx);
            assert_eq!(
                from_markdown(&markdown, &kind),
                Ok(table(
                    json!({"type": "tableHeader", "content": [para(json!([t("a")]))]})
                )),
                "{markdown}"
            );
        }
        // Code blocks end lines with `\n`.
        let code = doc(json!([{"type": "codeBlock", "content": [t("a\r\nb\rc")]}]));
        assert_eq!(
            from_markdown(&to_markdown(&code, &kind, &ctx), &kind),
            Ok(doc(
                json!([{"type": "codeBlock", "content": [t("a\nb\nc")]}])
            ))
        );
        // Empty paragraphs are left out, `start: 1` and empty `fields` go.
        let shapes = doc(json!([
            {"type": "paragraph"},
            para(json!([t("a")])),
            {"type": "paragraph", "content": []},
            {"type": "orderedList", "attrs": {"start": 1}, "content": [item("listItem", json!([para(json!([t("b")]))]))]},
            {"type": "block", "attrs": {"blockType": "callout", "fields": {}}}
        ]));
        assert_eq!(
            from_markdown(&to_markdown(&shapes, &kind, &ctx), &kind),
            Ok(doc(json!([
                para(json!([t("a")])),
                {"type": "orderedList", "content": [item("listItem", json!([para(json!([t("b")]))]))]},
                {"type": "block", "attrs": {"blockType": "callout"}}
            ])))
        );
        // An empty paragraph beside other blocks goes, inside a container too; one alone
        // in a quote, an item or a cell stays (W1-R39, W1-R41).
        let beside = doc(json!([
            bullets(vec![json!([para(json!([t("a")])), {"type": "paragraph"}])]),
            {"type": "blockquote", "content": [{"type": "paragraph"}, para(json!([t("b")]))]},
            {"type": "taskList", "content": [task(true, json!([{"type": "paragraph"}, {"type": "paragraph"}]))]}
        ]));
        assert_eq!(
            from_markdown(&to_markdown(&beside, &kind, &ctx), &kind),
            Ok(doc(json!([
                bullets(vec![json!([para(json!([t("a")]))])]),
                {"type": "blockquote", "content": [para(json!([t("b")]))]},
                {"type": "taskList", "content": [task(true, json!([{"type": "paragraph"}]))]}
            ])))
        );
        // A table's first row is its header: GFM has no table without one (W1-R39).
        let row = |cell: &str, s: &str| json!({"type": "tableRow", "content": [{"type": cell, "content": [para(json!([t(s)]))]}]});
        let headless = doc(
            json!([{"type": "table", "content": [row("tableCell", "a"), row("tableCell", "b")]}]),
        );
        assert_eq!(
            from_markdown(&to_markdown(&headless, &kind, &ctx), &kind),
            Ok(doc(
                json!([{"type": "table", "content": [row("tableHeader", "a"), row("tableCell", "b")]}])
            ))
        );
        // A task item without `checked` reads back unchecked.
        let unset = doc(json!([{"type": "taskList", "content": [
            {"type": "taskItem", "content": [para(json!([t("a")]))]}
        ]}]));
        assert_eq!(
            from_markdown(&to_markdown(&unset, &kind, &ctx), &kind),
            Ok(doc(
                json!([{"type": "taskList", "content": [task(false, json!([para(json!([t("a")]))]))]}])
            ))
        );
        // Marks are a set: they read back in one order.
        let linked = doc(json!([para(json!([marked(
            "a",
            json!([
                {"type": "link", "attrs": {"href": "/a"}}, {"type": "bold"}
            ])
        )]))]));
        let markdown = to_markdown(&linked, &kind, &ctx);
        assert_eq!(
            from_markdown(&markdown, &kind),
            Ok(doc(json!([para(json!([marked(
                "a",
                json!([
                    {"type": "bold"}, {"type": "link", "attrs": {"href": "/a"}}
                ])
            )]))])))
        );
    }

    /// Text that starts a line the way structure does, after any indent, stays text
    /// wherever the line is (W1-R30).
    #[test]
    fn markdown_line_starts_stay_text() {
        let none = |_: &str, _: &Value| None;
        let ctx = RenderCtx {
            link_url: &none,
            title: &none,
            slug: &none,
            upload: &no_file,
        };
        let kind = body().kind;
        let openers = [
            "#", "-", "*", "+", "1.", "1)", ">", "```", "~~~", ":::x", "::x{}", "|", "---", "===",
            "<u>", "<div>",
        ];
        for indent in ["", " ", "  ", "   ", "    ", "\t"] {
            for opener in openers {
                let line = format!("{indent}{opener} b");
                let cell = |kind: &str| json!({"type": kind, "content": [para(json!([t(&line)]))]});
                let fixture = doc(json!([
                    para(json!([t(&line)])),
                    para(json!([t("a"), {"type": "hardBreak"}, t(&line)])),
                    para(json!([t(&format!("a\n{line}"))])),
                    heading(2, &line),
                    {"type": "table", "content": [
                        {"type": "tableRow", "content": [cell("tableHeader")]},
                        {"type": "tableRow", "content": [cell("tableCell")]}
                    ]}
                ]));
                let markdown = to_markdown(&fixture, &kind, &ctx);
                assert_eq!(
                    from_markdown(&markdown, &kind),
                    Ok(fixture),
                    "{line:?}\n{markdown}"
                );
            }
        }
    }

    /// Text holding line breaks that would read as structure if written as they are.
    const BROKEN: &str = "a\n::video{}\r\n# b";

    fn meta(value: Value) -> Value {
        json!({"type": "block", "attrs": {"blockType": "video", "fields": {"url": "u", "meta": value}}})
    }

    #[test]
    fn markdown_input_is_bounded() {
        let b = body();
        let over = "a".repeat(MAX_BYTES + 1);
        assert_eq!(
            from_markdown(&over, &b.kind),
            Err(vec![FieldError {
                path: String::new(),
                message: "Markdown can be 1048576 bytes at most".into()
            }])
        );
        assert!(from_markdown(&"a".repeat(MAX_BYTES), &b.kind).is_ok());
        // The depth limit counts the whole value: nesting inside blocks doesn't reset it.
        let quotes = |n: usize| format!("{}x", "> ".repeat(n));
        let nested = |n: usize| format!("::::callout\n:::aside\n{}\n:::\n::::", quotes(n));
        assert!(from_markdown(&quotes(30), &b.kind).is_ok());
        assert!(from_markdown(&nested(28), &b.kind).is_ok());
        assert_eq!(
            from_markdown(&nested(29), &b.kind).unwrap_err()[0].message,
            "line 3: nests more than 32 levels deep"
        );
        // Input built to be expensive is refused, or read, without blowing up: the
        // limits stop the tree before it grows past them.
        let cap = MAX_BYTES / 4;
        let deep_lines: String = (0..2_000).map(|i| quotes(i % 500) + "\n").collect();
        for (src, refusal) in [
            (
                "> - 1. ".repeat(cap / 7),
                Some("line 1: nests more than 32 levels deep"),
            ),
            (deep_lines, Some("line 32: nests more than 32 levels deep")),
            (
                "::::callout\n:::aside\n:::\n::::\n".repeat(30_000),
                Some("line 99999: holds more than 50000 nodes"),
            ),
            (
                "*a".repeat(cap / 2),
                Some("line 1: holds more than 50000 nodes"),
            ),
            (
                "|a|\n|-|\n".repeat(cap / 8),
                Some("line 12501: holds more than 50000 nodes"),
            ),
            ("[".repeat(cap), None),
            ("[a](".repeat(cap / 4), None),
            ("![".repeat(cap / 2), None),
            ("`".repeat(cap), None),
        ] {
            let shown: String = src.chars().take(20).collect();
            let got = from_markdown(&src, &b.kind)
                .map(|_| ())
                .map_err(|e| e[0].message.clone());
            match refusal {
                Some(m) => assert_eq!(got, Err(m.to_owned()), "{shown}"),
                None => assert!(got.is_ok(), "{shown}: {got:?}"),
            }
        }
    }

    #[test]
    fn markdown_inputs_convert_before_validation() {
        use crate::validate::{markdown_inputs, validate_document};
        let fields: Vec<Field> = serde_json::from_value(json!([
            body(),
            {"name": "layout", "type": "blocks", "blocks": [
                {"slug": "copy", "fields": [{"name": "text", "type": "richText"}]}
            ]}
        ]))
        .unwrap();
        let md = |s: &str| json!({"format": "markdown", "value": s});
        let mut input =
            json!({"body": md("**hi**"), "layout": [{"blockType": "copy", "text": md("*x*")}]});
        assert_eq!(
            markdown_inputs(&fields, &mut input, &|_| true)
                .map(|done| done.into_iter().map(|(path, _)| path).collect::<Vec<_>>()),
            Ok(vec!["body".to_owned(), "layout.0.text".to_owned()])
        );
        assert_eq!(
            input["body"],
            doc(json!([para(json!([marked(
                "hi",
                json!([{"type": "bold"}])
            )]))]))
        );
        let stored = validate_document(&fields, &input, None).unwrap();
        assert_eq!(
            stored["layout"][0]["text"],
            doc(json!([para(json!([marked(
                "x",
                json!([{"type": "italic"}])
            )]))]))
        );

        let refused =
            |mut input: Value| markdown_inputs(&fields, &mut input, &|_| true).unwrap_err();
        assert_eq!(
            refused(json!({"layout": [{"blockType": "copy", "text": md("ok\n\n<b>no</b>")}]})),
            vec![FieldError {
                path: "layout.0.text".into(),
                message: "line 3: raw HTML isn't allowed; the only tags are <u>…</u> and <br>"
                    .into()
            }]
        );
        assert_eq!(
            refused(json!({"body": md("[x](ftp://a)")})),
            vec![FieldError {
                path: "body.content.0.content.0.marks.0.attrs.href".into(),
                message: "line 1: links must start with http://, https://, mailto:, tel:, / or #"
                    .into()
            }]
        );
        let shape = "expected {\"format\": \"markdown\", \"value\": \"…\"}";
        for bad in [
            json!({"format": "html", "value": "x"}),
            json!({"format": "markdown"}),
            json!({"format": "markdown", "value": "x", "extra": 1}),
        ] {
            assert_eq!(
                refused(json!({ "body": bad })),
                vec![FieldError {
                    path: "body".into(),
                    message: shape.into()
                }]
            );
        }

        // Validation never converts: Markdown that reaches it unconverted skipped the field
        // rules that run on the converted form, so it's refused (W1-R26).
        let unconverted = "Markdown must be converted before validation";
        assert_eq!(
            validate_document(
                &fields,
                &json!({"body": md("hi"), "layout": [{"blockType": "copy", "text": md("x")}]}),
                None
            ),
            Err(vec![
                FieldError {
                    path: "body".into(),
                    message: unconverted.into()
                },
                FieldError {
                    path: "layout.0.text".into(),
                    message: unconverted.into()
                },
            ])
        );
        // Without the API to find it by, a document named by slug is refused.
        let mut input = json!({"body": md("[x](doc:posts/intro)")});
        markdown_inputs(&fields, &mut input, &|_| true).unwrap();
        assert_eq!(
            validate_document(&fields, &input, None).unwrap_err()[0].message,
            "names its document by slug; it must be saved with the document's ID"
        );
    }

    #[test]
    fn many_directive_attributes_parse_in_linear_time() {
        let mut s: String = (0..50_000).map(|i| format!("k{i}=\"v\" ")).collect();
        s.insert(0, '{');
        s.push('}');
        let start = crate::cpu_time();
        assert_eq!(attributes(&s).map(|a| a.len()), Some(50_000));
        // Linear work is milliseconds even in a debug build; quadratic took seconds.
        assert!(crate::cpu_time() - start < std::time::Duration::from_secs(2));
        assert_eq!(
            attributes(r#"{a="1" b="2" a="3"}"#),
            None,
            "a key given twice"
        );
        // What older output left unescaped still reads back.
        assert_eq!(
            attributes(r#"{a="[x](y) <b> & *_`~|!"}"#),
            Some(vec![("a".into(), "[x](y) <b> & *_`~|!".into())])
        );
        assert_eq!(attributes(r#"{a="\q"}"#), None, "an unknown escape");
    }
}
