//! YAML front matter, read safely and by the field's own kind (spec D4).

use std::borrow::Cow;

use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use serde_saphyr::Spanned;
use tachyon_core::schema::{FieldKind, data_fields};

/// Front matter as written: a scalar keeps its source text until the field it lands
/// in says what it is.
#[derive(Debug, Clone, PartialEq)]
pub enum Fm {
    Null,
    Bool(bool),
    Scalar { text: String, quoted: bool },
    Seq(Vec<Fm>),
    Map(Vec<(String, Fm)>),
}

/// A file cut into its front matter and its body.
#[derive(Debug, PartialEq)]
pub struct Split<'a> {
    pub front: Option<Vec<(String, Fm)>>,
    pub body: &'a str,
    /// The 1-based line the body starts on.
    pub body_line: usize,
}

/// Front matter is at most this many bytes (spec D14).
const CAP: usize = 64 * 1024;

const TEXT: FieldKind = FieldKind::Text {
    min_length: None,
    max_length: None,
    has_many: false,
    min_rows: None,
    max_rows: None,
};

const NUMBER: FieldKind = FieldKind::Number {
    min: None,
    max: None,
    integer: false,
    has_many: false,
    min_rows: None,
    max_rows: None,
};

/// How deep front matter nests, counting its own top map; past it `split` refuses it.
const MAX_DEPTH: usize = 32;

const NON_FINITE: &str = "JSON can't hold infinity or NaN";

/// Cuts `src` into front matter and body. Front matter is there only when line 1 is
/// `---`, and then a later line must be exactly `---`; otherwise the whole file is the
/// body.
pub fn split(src: &str) -> Result<Split<'_>, String> {
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let all = Split {
        front: None,
        body: src,
        body_line: 1,
    };
    let Some(rest) = src
        .strip_prefix("---\n")
        .or_else(|| src.strip_prefix("---\r\n"))
    else {
        return Ok(all);
    };
    let mut at = 0;
    for (i, l) in rest.split_inclusive('\n').enumerate() {
        let bare = l.strip_suffix('\n').unwrap_or(l);
        if bare.strip_suffix('\r').unwrap_or(bare) == "---" {
            let yaml = &rest[..at];
            if yaml.len() > CAP {
                return Err(format!("front matter is over {} KiB", CAP / 1024));
            }
            return Ok(Split {
                front: Some(parse(yaml)?),
                body: &rest[at + l.len()..],
                // line 1 is the opening `---`, line i + 2 the closing one
                body_line: i + 3,
            });
        }
        at += l.len();
    }
    Err("front matter has no closing `---`".into())
}

/// Front matter for `fields`, in their order, between `---` fences. `split` and `typed`
/// read each value back as it is here, whatever the field's kind (spec D4). A value
/// nested deeper than `split` reads is refused, so nothing is written that can't be read.
pub fn write(fields: &[(&str, &Value, Option<&FieldKind>)]) -> Result<String, String> {
    if let Some((k, ..)) = fields.iter().find(|(_, v, _)| depth(v) >= MAX_DEPTH) {
        return Err(format!(
            "`{k}` is nested more than {} levels deep; front matter can't hold it",
            MAX_DEPTH - 1
        ));
    }
    if fields.is_empty() {
        // serde-saphyr would write `{}`
        return Ok("---\n---\n".into());
    }
    let map = Out::Map(
        fields
            .iter()
            .map(|(k, v, f)| (*k, Out::Value(v, *f)))
            .collect(),
    );
    Ok(format!("---\n{}---\n", yaml(&map)))
}

/// How many lists and objects deep `v` nests: 0 for a scalar.
fn depth(v: &Value) -> usize {
    match v {
        Value::Array(items) => 1 + items.iter().map(depth).max().unwrap_or(0),
        Value::Object(map) => 1 + map.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// What `write` serializes: values in the given key order, each string checked; each
/// value with its field's kind, where it has one, so nested keys follow the schema.
enum Out<'a> {
    Map(Vec<(&'a str, Out<'a>)>),
    Value(&'a Value, Option<&'a FieldKind>),
    /// A string as serde-saphyr would write it, unchecked.
    Str(&'a str),
}

impl serde::Serialize for Out<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Out::Map(map) => s.collect_map(map.iter().map(|(k, v)| (k, v))),
            Out::Value(Value::String(t), _) if !reads_back(t) => {
                serde_saphyr::DoubleQuoted(t).serialize(s)
            }
            Out::Value(Value::String(t), _) => s.serialize_str(t),
            Out::Str(t) => s.serialize_str(t),
            // An array or blocks field's rows are each read by its kind.
            Out::Value(Value::Array(items), kind) => {
                let rows = kind
                    .filter(|k| matches!(k, FieldKind::Array { .. } | FieldKind::Blocks { .. }));
                s.collect_seq(items.iter().map(|v| Out::Value(v, rows)))
            }
            Out::Value(Value::Object(map), kind) => {
                match kind.and_then(|k| super::object_fields(k, map)) {
                    Some((fields, own)) => {
                        let fields = data_fields(fields);
                        let entries = super::in_order(&fields, own, map).into_iter();
                        s.collect_map(
                            entries.map(|(k, v, f)| (k, Out::Value(v, f.map(|f| &f.kind)))),
                        )
                    }
                    None => s.collect_map(map.iter().map(|(k, v)| (k, Out::Value(v, None)))),
                }
            }
            Out::Value(v, _) => v.serialize(s),
        }
    }
}

fn yaml(out: &Out) -> String {
    // A long line stays one line: folding it at 80 columns rewraps a string someone wrote
    // on one line, and every pull into Git shows that as a change. Text with newlines still
    // goes as a `|` block.
    let options = serde_saphyr::ser_options! { folded_wrap_chars: usize::MAX };
    serde_saphyr::to_string_with_options(out, options).expect("JSON values serialize to YAML")
}

/// Whether serde-saphyr's own choice for `t` reads back as `t` in a field of any kind;
/// when it doesn't, `write` double-quotes it.
fn reads_back(t: &str) -> bool {
    let value = Value::String(t.into());
    let src = format!("---\n{}---\n", yaml(&Out::Map(vec![("x", Out::Str(t))])));
    // a field's kind changes only how a plain scalar reads: as text, number or json
    let kinds = [TEXT, NUMBER, FieldKind::Json];
    match split(&src).map(|s| s.front) {
        Ok(Some(front)) if front.len() == 1 => kinds
            .iter()
            .all(|k| typed(&front[0].1, k).as_ref() == Ok(&value)),
        _ => false,
    }
}

fn parse(yaml: &str) -> Result<Vec<(String, Fm)>, String> {
    use serde_saphyr::options::{DuplicateKeyPolicy, MergeKeyPolicy, NonFiniteFloatPolicy};
    let options = serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_reader_input_bytes: Some(CAP),
            max_total_scalar_bytes: CAP,
            max_documents: 1,
            max_anchors: 0,
            max_aliases: 0,
            // guards the stack: a debug build overflows a 2 MiB thread (a tokio
            // worker's, or a test's) at about 55 levels, so the default 64 isn't enough
            max_depth: MAX_DEPTH,
        },
        duplicate_keys: DuplicateKeyPolicy::Error,
        merge_keys: MergeKeyPolicy::Error,
        reject_unsupported_tags: true,
        // one line, and the untrusted source isn't echoed to stderr
        with_snippet: false,
        strict_booleans: true,
        // non-finite floats reach the visitor, which takes their text from the source
        non_finite_float_policy: NonFiniteFloatPolicy::PassThrough,
        alias_limits: serde_saphyr::alias_limits! {
            max_total_replayed_events: 0,
            max_replay_stack_depth: 0,
            max_alias_expansions_per_anchor: 0,
        },
    };
    let top: Option<Spanned<Node>> =
        serde_saphyr::from_str_with_options(yaml, options).map_err(|e| e.to_string())?;
    match top.map(|n| fm(n, yaml)).transpose()? {
        None | Some(Fm::Null) => Ok(Vec::new()),
        Some(Fm::Map(map)) => Ok(map),
        Some(_) => Err("front matter must be `key: value` lines".into()),
    }
}

/// Reads `fm` as the field `kind` takes it (spec D4): a plain scalar is a number only
/// in a number field, and otherwise the string as written.
pub fn typed(fm: &Fm, kind: &FieldKind) -> Result<Value, String> {
    Ok(match fm {
        Fm::Null => Value::Null,
        Fm::Bool(b) => Value::Bool(*b),
        Fm::Scalar { text, quoted: true } => Value::String(text.clone()),
        Fm::Scalar {
            text,
            quoted: false,
        } => {
            let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
            if [".inf", ".Inf", ".INF", ".nan", ".NaN", ".NAN"].contains(&unsigned) {
                return Err(NON_FINITE.into());
            }
            match kind {
                // a json field holds any type, so it reads the YAML 1.2 core schema
                FieldKind::Number { .. } => number(text)?.unwrap_or_else(|| text.as_str().into()),
                FieldKind::Json => number(text)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| text.as_str().into()),
                _ => text.as_str().into(),
            }
        }
        // a list is a hasMany field (or rows): each item reads by the same kind
        Fm::Seq(items) => items
            .iter()
            .map(|i| typed(i, kind))
            .collect::<Result<_, _>>()?,
        Fm::Map(map) => {
            let fields = match kind {
                FieldKind::Group { fields } | FieldKind::Array { fields, .. } => {
                    data_fields(fields)
                }
                FieldKind::Blocks { blocks, .. } => {
                    let block_type = map.iter().find_map(|(k, v)| match v {
                        Fm::Scalar { text, .. } if k == "blockType" => Some(text),
                        _ => None,
                    });
                    blocks
                        .iter()
                        .find(|b| Some(b.slug()) == block_type.map(String::as_str))
                        .and_then(|b| b.def())
                        .map(|d| data_fields(&d.fields))
                        .unwrap_or_default()
                }
                _ => Cow::Borrowed(&[][..]),
            };
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                let child = fields.iter().find(|f| f.name == *k).map(|f| &f.kind);
                let kind = match child {
                    Some(c) => c,
                    // a block row's `id` and `blockType` are text, whatever they look like
                    None if matches!(kind, FieldKind::Blocks { .. })
                        && (k == "id" || k == "blockType") =>
                    {
                        &TEXT
                    }
                    // a key that isn't a field: the server refuses it, so json will do
                    None => &FieldKind::Json,
                };
                out.insert(k.clone(), typed(v, kind)?);
            }
            Value::Object(out)
        }
    })
}

/// A YAML 1.2 core number: decimal (leading zeros allowed), `0x`, `0o`, or a float.
/// `None` when `text` isn't one; an error when it overflows to infinity (`1e999`) or
/// signs a `0x`/`0o` (`-0x10`), which YAML doesn't read as a number.
fn number(text: &str) -> Result<Option<Value>, String> {
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    if digits.starts_with("0x") || digits.starts_with("0o") {
        if digits.len() != text.len() {
            // a plain scalar can hold a control character such as U+0085: push escapes
            // every line it prints
            return Err(format!(
                "`{text}` isn't a number: YAML puts no sign on 0x or 0o"
            ));
        }
        let radix = if digits.starts_with("0x") { 16 } else { 8 };
        let d = &digits[2..];
        return Ok(i64::from_str_radix(d, radix)
            .ok()
            .filter(|_| !d.starts_with(['+', '-']))
            .map(Value::from));
    }
    // Rust also reads `inf`, `nan` and `infinity`; YAML doesn't, so a digit is required.
    if !digits.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        || !digits.contains(|c: char| c.is_ascii_digit())
    {
        return Ok(None);
    }
    if let Ok(n) = text.parse::<i64>() {
        return Ok(Some(n.into()));
    }
    // JSON holds integers up to u64::MAX exactly; as a float they'd lose digits
    if let Ok(n) = text.parse::<u64>() {
        return Ok(Some(n.into()));
    }
    let Ok(f) = text.parse::<f64>() else {
        return Ok(None);
    };
    if !f.is_finite() {
        return Err(NON_FINITE.into());
    }
    // `1e3` is 1000, as JSON writes it
    if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
        return Ok(Some((f as i64).into()));
    }
    Ok(serde_json::Number::from_f64(f).map(Value::Number))
}

/// What serde-saphyr hands over; `fm` turns it into `Fm` with the source text.
enum Node {
    Null,
    Bool(bool),
    Str(String),
    /// A number: its text is taken from the source, so `010` stays `010`.
    Number {
        finite: bool,
    },
    Seq(Vec<Spanned<Node>>),
    Map(Vec<(String, Spanned<Node>)>),
}

fn fm(node: Spanned<Node>, src: &str) -> Result<Fm, String> {
    let span = node.referenced.span();
    let at = || -> Result<&str, String> {
        let start = span.byte_offset().ok_or("no source position")? as usize;
        let len = span.byte_len().ok_or("no source position")? as usize;
        src.get(start..start + len)
            .ok_or_else(|| "no source position".into())
    };
    Ok(match node.value {
        Node::Null => Fm::Null,
        Node::Bool(b) => Fm::Bool(b),
        Node::Str(text) => Fm::Scalar {
            quoted: !plain(src, at()?)?,
            text,
        },
        // a tagged one (`!!float .inf`) has no plain text that `typed` could refuse
        Node::Number { finite: false } if !plain(src, at()?)? => return Err(NON_FINITE.into()),
        // `!!int "12"`: its span keeps the quotes, so read the quoted scalar again
        Node::Number { .. } if at()?.starts_with(['"', '\'']) => Fm::Scalar {
            text: serde_saphyr::from_str(at()?).map_err(|e| e.to_string())?,
            quoted: true,
        },
        Node::Number { .. } => Fm::Scalar {
            text: at()?.to_string(),
            quoted: false,
        },
        Node::Seq(items) => Fm::Seq(
            items
                .into_iter()
                .map(|i| fm(i, src))
                .collect::<Result<_, _>>()?,
        ),
        Node::Map(map) => Fm::Map(
            map.into_iter()
                .map(|(k, v)| Ok((k, fm(v, src)?)))
                .collect::<Result<_, String>>()?,
        ),
    })
}

/// Whether the scalar at `at` (a slice of `src`) is plain. A span starts after a tag or
/// a block scalar's `|`/`>` header, so the text before it tells; anything unexpected
/// there (a comment, say) reads as not plain, which keeps the value a string.
fn plain(src: &str, at: &str) -> Result<bool, String> {
    if at.starts_with(['"', '\'']) {
        return Ok(false);
    }
    let start = at.as_ptr() as usize - src.as_ptr() as usize;
    let before = src[..start].trim_end();
    // `|- # see:` or `!!str # c:` ends in `:`, but the comment hides what's before it.
    // Strictly conservative: any `#` on the line (cut at `\n` or `\r`, both YAML line
    // breaks) makes it not plain, inside quotes or a key or not; that keeps a string.
    if before
        .rsplit(['\n', '\r'])
        .next()
        .is_some_and(|l| l.contains('#'))
    {
        return Ok(false);
    }
    let header = before.trim_end_matches(|c: char| c == '+' || c == '-' || c.is_ascii_digit());
    if header.ends_with(['|', '>']) {
        return Ok(false);
    }
    Ok(before.is_empty() || before.ends_with([':', '-', '[', ',', '{', '?']))
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(NodeVisitor)
    }
}

struct NodeVisitor;

impl<'de> Visitor<'de> for NodeVisitor {
    type Value = Node;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a YAML value")
    }
    fn visit_unit<E>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }
    fn visit_none<E>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }
    fn visit_bool<E>(self, b: bool) -> Result<Node, E> {
        Ok(Node::Bool(b))
    }
    fn visit_i64<E>(self, _: i64) -> Result<Node, E> {
        Ok(Node::Number { finite: true })
    }
    fn visit_u64<E>(self, _: u64) -> Result<Node, E> {
        Ok(Node::Number { finite: true })
    }
    fn visit_i128<E>(self, _: i128) -> Result<Node, E> {
        Ok(Node::Number { finite: true })
    }
    fn visit_u128<E>(self, _: u128) -> Result<Node, E> {
        Ok(Node::Number { finite: true })
    }
    fn visit_f64<E>(self, f: f64) -> Result<Node, E> {
        Ok(Node::Number {
            finite: f.is_finite(),
        })
    }
    fn visit_str<E>(self, s: &str) -> Result<Node, E> {
        Ok(Node::Str(s.into()))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> {
        let mut items = Vec::new();
        while let Some(i) = seq.next_element()? {
            items.push(i);
        }
        Ok(Node::Seq(items))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
        let mut out: Vec<(String, Spanned<Node>)> = Vec::new();
        while let Some((k, v)) = map.next_entry::<String, Spanned<Node>>()? {
            out.push((k, v));
        }
        Ok(Node::Map(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text() -> FieldKind {
        serde_json::from_value(json!({"type": "text"})).unwrap()
    }
    fn number() -> FieldKind {
        serde_json::from_value(json!({"type": "number"})).unwrap()
    }
    fn boolean() -> FieldKind {
        serde_json::from_value(json!({"type": "boolean"})).unwrap()
    }

    /// Asserts `yaml` is refused, for the reason `why` names.
    fn refused(yaml: &str, why: &str) {
        let e = front(yaml).unwrap_err();
        assert!(e.contains(why), "{yaml:?}: {e}");
    }

    fn front(src: &str) -> Result<Vec<(String, Fm)>, String> {
        split(&format!("---\n{src}\n---\n")).map(|s| s.front.unwrap())
    }

    /// The one value `x:` holds in `x: <yaml>`.
    fn one(yaml: &str) -> Fm {
        let mut f = front(&format!("x: {yaml}")).unwrap_or_else(|e| panic!("{yaml}: {e}"));
        f.remove(0).1
    }

    fn read(yaml: &str, kind: &FieldKind) -> Result<Value, String> {
        typed(&one(yaml), kind)
    }

    fn plain(t: &str) -> Fm {
        Fm::Scalar {
            text: t.into(),
            quoted: false,
        }
    }

    #[test]
    fn strings_that_look_like_other_types_are_quoted() {
        for s in [
            "no",
            "010",
            "~",
            "true",
            "2026-10-28",
            "1_000",
            "+0x1",
            "+0x",
            "-0o9",
            "+0xg",
            "null",
            "",
        ] {
            let v = json!(s);
            let src = write(&[("x", &v, None)]).unwrap();
            let front = split(&src).unwrap().front.unwrap();
            assert!(
                matches!(&front[0].1, Fm::Scalar { quoted: true, .. }),
                "{s}: {src}"
            );
            for k in [text(), number(), FieldKind::Json] {
                assert_eq!(typed(&front[0].1, &k), Ok(v.clone()), "{s}: {src}");
            }
        }
        assert_eq!(
            write(&[
                ("title", &json!("Hello world"), None),
                ("count", &json!(10), None)
            ]),
            Ok("---\ntitle: Hello world\ncount: 10\n---\n".into())
        );
    }

    #[test]
    fn write_refuses_what_split_would() {
        let nest = |n: usize| (0..n).fold(json!(1), |v, _| json!([v]));
        let ok = write(&[("x", &nest(MAX_DEPTH - 1), None)]).unwrap();
        assert!(split(&ok).is_ok());
        let e = write(&[("x", &nest(MAX_DEPTH), None)]).unwrap_err();
        assert_eq!(
            e,
            "`x` is nested more than 31 levels deep; front matter can't hold it"
        );
        let deep = json!({"a": {"b": nest(MAX_DEPTH)}});
        assert!(
            write(&[("x", &json!(1), None), ("y", &deep, None)])
                .unwrap_err()
                .starts_with("`y`")
        );
    }

    #[test]
    fn a_long_line_stays_one_line() {
        let long = Value::String("word ".repeat(60).trim_end().to_owned());
        let lines = Value::String("one\ntwo\n".into());
        let out = write(&[("summary", &long, None), ("body", &lines, None)]).unwrap();
        assert_eq!(
            out,
            format!(
                "---\nsummary: {}\nbody: |\n  one\n  two\n---\n",
                long.as_str().unwrap()
            )
        );
        let back = split(&out).unwrap().front.unwrap();
        assert_eq!(back.len(), 2);
    }

    #[test]
    fn no_fields_write_an_empty_block() {
        assert_eq!(write(&[]), Ok("---\n---\n".into()));
        assert_eq!(split(&write(&[]).unwrap()).unwrap().front, Some(Vec::new()));
    }

    #[test]
    fn nested_scalars_keep_their_source_text() {
        let f = front("a: [010, '010']\nb: {c: 1_000}").unwrap();
        assert_eq!(
            f,
            vec![
                (
                    "a".into(),
                    Fm::Seq(vec![
                        plain("010"),
                        Fm::Scalar {
                            text: "010".into(),
                            quoted: true
                        }
                    ])
                ),
                ("b".into(), Fm::Map(vec![("c".into(), plain("1_000"))])),
            ]
        );

        // spans are byte offsets: a multibyte character before a number mustn't shift it
        let f = front("t: é\nn: [010]").unwrap();
        assert_eq!(f[0].1, plain("é"));
        assert_eq!(f[1].1, Fm::Seq(vec![plain("010")]));
    }

    #[test]
    fn tagged_and_block_scalars_are_not_plain() {
        let quoted = |t: &str| Fm::Scalar {
            text: t.into(),
            quoted: true,
        };
        assert_eq!(one("!!str 010"), quoted("010"));
        assert_eq!(one("|-\n  010"), quoted("010"));
        assert_eq!(one(">\n  a\n  b"), quoted("a b\n"));
        assert_eq!(one("\"010\""), quoted("010"));
        assert_eq!(
            front("x:\n  - |-\n    010\n  - 010").unwrap()[0].1,
            Fm::Seq(vec![quoted("010"), plain("010")])
        );
        assert_eq!(read("|-\n  010", &number()), Ok(json!("010")));
        assert_eq!(one("hello\n  world"), plain("hello world"));

        // a comment after the header or tag mustn't hide it
        for y in ["|- # see:\n  123", "!!str # c:\n  123"] {
            assert_eq!(one(y), quoted("123"), "{y}");
            assert_eq!(read(y, &FieldKind::Json), Ok(json!("123")), "{y}");
        }
        assert_eq!(
            read("|- # see:\n  .inf", &FieldKind::Json),
            Ok(json!(".inf"))
        );
        // a phantom quote in a plain key mustn't hide the comment either
        for y in [
            "a 'b: |- # c:\n  123",
            "a,'b: !!str # c:\n  123",
            "a:'b: !!str # c:\n  123",
            "x: [a 'b, !!str # c:\n  123]",
        ] {
            let f = front(y).unwrap_or_else(|e| panic!("{y}: {e}"));
            let fm = match &f[0].1 {
                Fm::Seq(items) => &items[1],
                fm => fm,
            };
            assert_eq!(typed(fm, &FieldKind::Json), Ok(json!("123")), "{y}");
        }
        // quotes aren't tracked, so a `#` inside them makes a later plain string read as
        // quoted; that errs toward a string, which is safe. An untagged number isn't a
        // string, so it stays plain.
        // a bare `\r` breaks a line in YAML too
        for y in [
            "x: !!str\r# c:\r  123",
            "x: [!!str\r# c:\r 123]",
            "x: !!str\r\n# c:\r\n  123",
        ] {
            let fm = match front(y)
                .unwrap_or_else(|e| panic!("{y:?}: {e}"))
                .remove(0)
                .1
            {
                Fm::Seq(mut items) => items.remove(0),
                fm => fm,
            };
            assert_eq!(typed(&fm, &FieldKind::Json), Ok(json!("123")), "{y:?}");
        }
        assert_eq!(
            one("['a #b:', abc, 123]"),
            Fm::Seq(vec![quoted("a #b:"), quoted("abc"), plain("123")])
        );
    }

    #[test]
    fn a_quoted_number_tag_reads_as_its_unquoted_text() {
        let quoted = |t: &str| Fm::Scalar {
            text: t.into(),
            quoted: true,
        };
        assert_eq!(one("!!int \"12\""), quoted("12"));
        assert_eq!(one("!!int '12'"), quoted("12"));
        assert_eq!(one("!!int \"1\\x32\""), quoted("12"));
        assert_eq!(read("!!int \"12\"", &number()), Ok(json!("12")));
    }

    #[test]
    fn deep_nesting_fails_in_one_line() {
        let flow = format!("x: {}{}", "[".repeat(100), "]".repeat(100));
        let block: String = (0..100).map(|i| format!("{}k:\n", " ".repeat(i))).collect();
        for y in [flow, block] {
            let e = front(&y).unwrap_err();
            assert!(!e.contains('\n') && e.contains("Depth"), "{e}");
        }
        // as deep as the guard allows still reads, on a test's 2 MiB stack
        let flow = format!("x: {}{}", "[".repeat(31), "]".repeat(31));
        assert!(front(&flow).is_ok());
    }

    #[test]
    fn scalar_pins() {
        for s in ["no", "yes", "on", "off", "y", "n"] {
            assert_eq!(read(s, &text()), Ok(json!(s)), "{s}");
        }
        for (s, b) in [
            ("True", true),
            ("TRUE", true),
            ("true", true),
            ("False", false),
            ("FALSE", false),
            ("false", false),
        ] {
            assert_eq!(read(s, &text()), Ok(json!(b)), "{s}");
        }
        assert_eq!(front("summary:").unwrap()[0].1, Fm::Null);
        assert_eq!(typed(&Fm::Null, &text()), Ok(Value::Null));
        for s in ["~", "null"] {
            assert_eq!(read(s, &text()), Ok(Value::Null), "{s}");
        }
        for s in ["2026-10-28", "010", "1_000", "1.10", "0x10", "1e3"] {
            assert_eq!(read(s, &text()), Ok(json!(s)), "{s}");
        }
        assert_eq!(read("010", &number()), Ok(json!(10)));
        assert_eq!(read("1.10", &number()), Ok(json!(1.1)));
        assert_eq!(read("1e3", &number()), Ok(json!(1000)));
        assert_eq!(read("0x10", &number()), Ok(json!(16)));
        for s in ["-0x10", "+0o17", "+0x1"] {
            assert!(read(s, &number()).unwrap_err().contains("sign"), "{s}");
        }
        assert_eq!(read("'010'", &number()), Ok(json!("010")));
        for s in [".inf", "-.inf", ".nan"] {
            for k in [text(), number(), boolean()] {
                assert_eq!(
                    read(s, &k),
                    Err("JSON can't hold infinity or NaN".into()),
                    "{s}"
                );
            }
        }
        // A bare `no` never becomes false, whatever the field.
        for k in [text(), number(), boolean()] {
            assert_eq!(read("no", &k), Ok(json!("no")));
        }
        assert_eq!(
            read("[1, no]", &number()),
            Ok(json!([1, "no"])),
            "hasMany reads each item by the same kind"
        );
    }

    #[test]
    fn blocks_rows_read_by_their_block() {
        let blocks: FieldKind = serde_json::from_value(json!({"type": "blocks", "blocks": [
            {"slug": "stat", "fields": [
                {"name": "n", "type": "number"},
                {"name": "label", "type": "text"},
                {"type": "row", "fields": [{"name": "m", "type": "number"}]},
            ]},
            {"slug": "quote", "fields": [{"name": "n", "type": "text"}]},
        ]}))
        .unwrap();
        assert_eq!(
            read(
                "[{blockType: stat, n: 010, label: 010, m: 1e3}, {blockType: quote, n: 010}]",
                &blocks
            ),
            Ok(json!([
                {"blockType": "stat", "n": 10, "label": "010", "m": 1000},
                {"blockType": "quote", "n": "010"},
            ]))
        );
        assert_eq!(
            read(
                "[{blockType: 404, id: 1}, {blockType: stat, id: 2, n: 3}]",
                &blocks
            ),
            Ok(json!([{"blockType": "404", "id": "1"}, {"blockType": "stat", "id": "2", "n": 3}])),
            "id and blockType read as text"
        );
        let group: FieldKind = serde_json::from_value(json!({"type": "group", "fields": [
            {"type": "collapsible", "label": "More", "fields": [{"name": "n", "type": "number"}]},
        ]}))
        .unwrap();
        assert_eq!(read("{n: 010}", &group), Ok(json!({"n": 10})));
        // only a block row's id is text: elsewhere a key that isn't a field reads as json
        assert_eq!(read("{n: 1, id: 5}", &group), Ok(json!({"n": 1, "id": 5})));
        let array: FieldKind = serde_json::from_value(
            json!({"type": "array", "fields": [{"name": "n", "type": "number"}]}),
        )
        .unwrap();
        assert_eq!(
            read("[{id: 5, n: 1}]", &array),
            Ok(json!([{"id": 5, "n": 1}]))
        );
        assert_eq!(read("{id: 5}", &FieldKind::Json), Ok(json!({"id": 5})));
    }

    #[test]
    fn two_signs_make_a_string_not_infinity() {
        for s in ["--.inf", "+-.Inf", "---.nan"] {
            for k in [text(), number(), FieldKind::Json] {
                assert_eq!(read(s, &k), Ok(json!(s)), "{s}");
            }
        }
    }

    #[test]
    fn an_integer_past_i64_reads_exactly() {
        for k in [number(), FieldKind::Json] {
            assert_eq!(read("18446744073709551615", &k), Ok(json!(u64::MAX)));
            assert_eq!(read("9223372036854775808", &k), Ok(json!(1u64 << 63)));
        }
    }

    #[test]
    fn a_json_field_reads_the_yaml_core_schema() {
        let j = FieldKind::Json;
        for (yaml, want) in [
            ("010", json!(10)),
            ("-7", json!(-7)),
            ("0x10", json!(16)),
            ("0o17", json!(15)),
            ("1.10", json!(1.1)),
            ("1e3", json!(1000)),
            ("true", json!(true)),
            ("FALSE", json!(false)),
            ("~", Value::Null),
            ("null", Value::Null),
            ("no", json!("no")),
            ("on", json!("on")),
            ("1_000", json!("1_000")),
            ("2026-10-28", json!("2026-10-28")),
            ("'010'", json!("010")),
            ("-0x10", json!("-0x10")),
            ("+0o17", json!("+0o17")),
            (
                "{a: 1, b: [no, 2.5], c: {d: ~}}",
                json!({"a": 1, "b": ["no", 2.5], "c": {"d": null}}),
            ),
        ] {
            assert_eq!(read(yaml, &j), Ok(want), "{yaml}");
        }
    }

    #[test]
    fn non_finite_floats_fail_and_overflow_reads_as_written() {
        let both = |yaml: &str, k: &FieldKind| {
            front(&format!("x: {yaml}")).and_then(|f| typed(&f[0].1, k))
        };
        for y in [
            "!!float .inf",
            "!!float -.inf",
            "!!float .nan",
            "!!float '.inf'",
            ".Inf",
            "-.inf",
        ] {
            for k in [text(), number(), boolean(), FieldKind::Json] {
                assert_eq!(both(y, &k), Err(NON_FINITE.into()), "{y}");
            }
        }
        for k in [text(), FieldKind::Json] {
            assert_eq!(both("1e999", &k), Ok(json!("1e999")));
            assert_eq!(both("[-1e999]", &k), Ok(json!(["-1e999"])));
        }
        assert_eq!(both("1e999", &number()), Err(NON_FINITE.into()));
        assert_eq!(both("'.inf'", &number()), Ok(json!(".inf")));
    }

    #[test]
    fn errors_are_one_line_without_the_source() {
        let e = front("title: a secret line\nx: !custom 1").unwrap_err();
        assert!(!e.contains('\n') && !e.contains("secret"), "{e}");
        assert!(e.contains("line 2"), "{e}");
    }

    #[test]
    fn include_tag_fails() {
        refused("x: !include /etc/passwd", "unsupported tag `!include`");
        refused("x: !custom 1", "unsupported tag");
    }

    #[test]
    fn anchors_and_aliases_fail() {
        refused("a: &x 1\nb: *x", "Anchors");
        refused("a: &x 1", "Anchors");
    }

    #[test]
    fn duplicate_keys_fail() {
        refused("slug: a\nslug: b", "duplicate mapping key: slug");
    }

    #[test]
    fn merge_keys_fail() {
        refused("base: {a: 1}\n<<: {a: 2}", "merge keys");
    }

    #[test]
    fn a_second_document_fails() {
        // A line that is exactly `---` ends the block, so these are the ways in.
        refused("a: 1\n--- # two\nb: 2", "Documents");
        refused("a: 1\n...\nb: 2", "Documents");
    }

    #[test]
    fn crlf_and_bom_read_like_lf() {
        let crlf = split("\u{feff}---\r\ntitle: Hi\r\n---\r\nBody\r\n\r\n---\r\n\r\nMore").unwrap();
        let lf = split("---\ntitle: Hi\n---\nBody\n\n---\n\nMore").unwrap();
        assert_eq!(crlf.front, lf.front);
        assert_eq!(crlf.front, Some(vec![("title".into(), plain("Hi"))]));
        assert_eq!(crlf.body.replace("\r\n", "\n"), lf.body);
        assert!(lf.body.contains("\n---\n"), "the thematic break stays");
        assert_eq!((crlf.body_line, lf.body_line), (4, 4));
    }

    #[test]
    fn front_matter_over_64_kib_fails() {
        let big = format!("x: \"{}\"", "a".repeat(64 * 1024));
        refused(&big, "front matter is over 64 KiB");
        let fits = format!("x: \"{}\"", "a".repeat(60 * 1024));
        assert!(front(&fits).is_ok());
    }

    #[test]
    fn no_front_matter_means_all_body() {
        let s = split("Hello\n---\n").unwrap();
        assert_eq!(
            s,
            Split {
                front: None,
                body: "Hello\n---\n",
                body_line: 1
            }
        );
        // Line 1 blank: a thematic break further down is the body's own.
        let src = "\n---\ntitle: x\n---\n";
        let s = split(src).unwrap();
        assert_eq!((s.front, s.body, s.body_line), (None, src, 1));
    }

    #[test]
    fn an_unclosed_block_fails() {
        assert_eq!(
            split("---\ntitle: x\n").unwrap_err(),
            "front matter has no closing `---`"
        );
        assert!(split("\u{feff}---\r\ntitle: x\r\n--- \r\n").is_err());
    }

    #[test]
    fn a_front_matter_that_is_not_a_map_fails() {
        assert!(split("---\n- a\n---\n").is_err());
    }
}
