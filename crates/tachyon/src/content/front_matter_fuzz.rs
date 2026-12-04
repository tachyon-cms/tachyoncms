//! Seeded fuzz for front matter. Round trip: random values for each field kind through
//! `write`, then `split` and `typed` with that kind, must come back as they went in.
//! Hostile input: random bytes and YAML-ish fragments through `split` and `typed` must
//! never panic, and every error is one line with no raw control character.

use serde_json::{Map, Value, json};
use tachyon_core::schema::FieldKind;

use super::front_matter::{split, typed, write};

/// xorshift64: the same cases every run.
struct Rng(u64);

impl Rng {
    fn n(&mut self, m: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % m as u64) as usize
    }

    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.n(xs.len())]
    }
}

/// Pieces of YAML syntax, words YAML 1.1 or 1.2 reads as something else, line breaks,
/// control characters and awkward Unicode.
const FRAGS: &[&str] = &[
    "a",
    "b c",
    "---",
    "...",
    ":",
    ": ",
    "#",
    " #",
    "- ",
    "-",
    "?",
    "? ",
    "[",
    "]",
    "{",
    "}",
    ",",
    "&a",
    "*a",
    "!",
    "!!str ",
    "|",
    ">",
    "'",
    "\"",
    "\\",
    "%",
    "@",
    "`",
    " ",
    "  ",
    "\t",
    "\n",
    "\n\n",
    "\r",
    "\r\n",
    "\u{0}",
    "\u{1b}",
    "\u{7f}",
    "\u{85}",
    "\u{a0}",
    "\u{2028}",
    "\u{feff}",
    "é",
    "e\u{301}",
    "\u{1F600}",
    "no",
    "yes",
    "on",
    "off",
    "y",
    "n",
    "True",
    "FALSE",
    "true",
    "~",
    "null",
    "010",
    "0x10",
    "-0x10",
    "+0o17",
    "1_000",
    "1.10",
    "1e3",
    "1e999",
    ".inf",
    "-.Inf",
    ".nan",
    "2026-10-28",
    "12:30:00",
    "-7",
    "0",
    "+0x",
    "-0o",
    "g",
    "9",
];

/// Mostly short; one in eight long enough for serde-saphyr to fold.
fn string(r: &mut Rng) -> String {
    let n = if r.n(8) == 0 { 10 + r.n(51) } else { r.n(5) };
    (0..n).map(|_| r.pick(FRAGS)).collect()
}

/// Integers and floats at the edges of what JSON and YAML write.
fn number(r: &mut Rng) -> Value {
    let f = [
        0.1,
        -0.0,
        1.5,
        1e15,
        1e300,
        -1e-300,
        5e-324,
        f64::MAX,
        f64::MIN,
        f64::EPSILON,
        9_007_199_254_740_993.0,
        1e19,
        2.0,
    ];
    let i = [0, -1, 10, i64::MAX, i64::MIN, 9_007_199_254_740_993];
    match r.n(5) {
        0 => json!(f[r.n(f.len())]),
        1 => json!(i[r.n(i.len())]),
        2 => json!([u64::MAX, i64::MAX as u64 + 1][r.n(2)]),
        3 => json!(r.n(1_000_000) as f64 / 1000.0),
        _ => json!(r.n(1_000_000) as i64 - 500_000),
    }
}

/// Any JSON value, `depth` levels deep at most.
fn any(r: &mut Rng, depth: usize) -> Value {
    match r.n(if depth == 0 { 4 } else { 6 }) {
        0 => Value::Null,
        1 => json!(r.n(2) == 0),
        2 => number(r),
        3 => string(r).into(),
        4 => (0..r.n(4)).map(|_| any(r, depth - 1)).collect(),
        _ => Value::Object(
            (0..r.n(4))
                .map(|_| (string(r), any(r, depth - 1)))
                .collect(),
        ),
    }
}

fn or_null(r: &mut Rng, v: impl FnOnce(&mut Rng) -> Value) -> Value {
    if r.n(8) == 0 { Value::Null } else { v(r) }
}

fn kind(v: Value) -> FieldKind {
    serde_json::from_value(v).unwrap()
}

/// A field kind and a value for it.
fn field(r: &mut Rng) -> (FieldKind, Value) {
    let row = |r: &mut Rng| {
        let mut m = Map::new();
        m.insert("id".into(), string(r).into());
        m.insert("n".into(), or_null(r, number));
        m.insert("t".into(), or_null(r, |r| string(r).into()));
        m
    };
    match r.n(9) {
        0 => (
            kind(json!({"type": "text"})),
            or_null(r, |r| string(r).into()),
        ),
        1 => (
            kind(json!({"type": "text", "hasMany": true})),
            (0..r.n(4)).map(|_| Value::from(string(r))).collect(),
        ),
        // `write` doesn't know the kind, so a string must survive a number field too
        2 => (
            kind(json!({"type": "number"})),
            or_null(r, |r| {
                if r.n(4) == 0 {
                    string(r).into()
                } else {
                    number(r)
                }
            }),
        ),
        3 => (
            kind(json!({"type": "number", "hasMany": true})),
            (0..r.n(4)).map(|_| number(r)).collect(),
        ),
        4 => (
            kind(json!({"type": "checkbox"})),
            or_null(r, |r| json!(r.n(2) == 0)),
        ),
        5 => (kind(json!({"type": "json"})), any(r, 3)),
        6 => (
            kind(json!({"type": "group", "fields": [
                {"name": "n", "type": "number"},
                {"name": "t", "type": "textarea"},
                {"name": "j", "type": "json"},
            ]})),
            json!({"n": or_null(r, number), "t": string(r), "j": any(r, 2)}),
        ),
        7 => (
            kind(json!({"type": "array", "fields": [
                {"name": "n", "type": "number"},
                {"name": "t", "type": "text"},
            ]})),
            (0..r.n(3)).map(|_| Value::Object(row(r))).collect(),
        ),
        _ => (
            kind(json!({"type": "blocks", "blocks": [
                {"slug": "stat", "fields": [
                    {"name": "n", "type": "number"},
                    {"name": "t", "type": "text"},
                ]},
                {"slug": "quote", "fields": [{"name": "t", "type": "text"}]},
            ]})),
            (0..r.n(3))
                .map(|_| {
                    let mut m = row(r);
                    let stat = r.n(2) == 0;
                    m.insert(
                        "blockType".into(),
                        if stat { "stat" } else { "quote" }.into(),
                    );
                    if !stat {
                        m.remove("n");
                    }
                    Value::Object(m)
                })
                .collect(),
        ),
    }
}

/// `got` is `want` read back: integers exactly, and a float as the same number (an
/// integral float reads back as the integer, as JSON writes it).
fn same(want: &Value, got: &Value) -> bool {
    match (want, got) {
        (Value::Number(w), Value::Number(g)) => match (w.as_i64(), w.as_u64()) {
            (Some(i), _) => g.as_i64() == Some(i),
            (_, Some(u)) => g.as_u64() == Some(u),
            _ => g.as_f64() == w.as_f64(),
        },
        (Value::Array(w), Value::Array(g)) => {
            w.len() == g.len() && w.iter().zip(g).all(|(w, g)| same(w, g))
        }
        (Value::Object(w), Value::Object(g)) => {
            w.len() == g.len() && w.iter().all(|(k, w)| g.get(k).is_some_and(|g| same(w, g)))
        }
        _ => want == got,
    }
}

#[test]
fn front_matter_round_trips() {
    const CASES: usize = 20_000;
    let mut r = Rng(0xc0ff_ee15_600d_f00d);
    let mut failures = Vec::new();
    for _ in 0..CASES {
        let fields: Vec<(String, FieldKind, Value)> = (0..1 + r.n(4))
            .map(|i| {
                let (k, v) = field(&mut r);
                (format!("f{i}"), k, v)
            })
            .collect();
        let refs: Vec<(&str, &Value, Option<&FieldKind>)> = (fields.iter())
            .map(|(n, k, v)| (n.as_str(), v, Some(k)))
            .collect();
        let src = format!("{}body\n---\n", write(&refs).unwrap());
        let back = split(&src).and_then(|s| {
            if s.body != "body\n---\n" {
                return Err(format!("body is {:?}", s.body));
            }
            let front = s.front.ok_or("no front matter")?;
            if front.len() != fields.len() {
                return Err(format!("{} keys", front.len()));
            }
            fields
                .iter()
                .zip(&front)
                .map(|((name, kind, _), (key, fm))| {
                    if name != key {
                        return Err(format!("key {key:?} for {name:?}"));
                    }
                    typed(fm, kind)
                })
                .collect::<Result<Vec<_>, _>>()
        });
        match back {
            Ok(got) if fields.iter().zip(&got).all(|((_, _, w), g)| same(w, g)) => {}
            Ok(got) => failures.push(format!("got {got:?}\n{src}")),
            Err(e) => failures.push(format!("{e}\n{src}")),
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {CASES} failed; first:\n{}",
        failures.len(),
        failures[..failures.len().min(3)].join("\n\n")
    );
}

#[test]
fn hostile_front_matter_fails_cleanly() {
    const CASES: usize = 50_000;
    let mut r = Rng(0x5eed_0bad_f00d_cafe);
    let mut failures = Vec::new();
    for _ in 0..CASES {
        let yaml = if r.n(4) == 0 {
            let bytes: Vec<u8> = (0..r.n(64)).map(|_| r.n(256) as u8).collect();
            String::from_utf8_lossy(&bytes).into_owned()
        } else {
            (0..r.n(40)).map(|_| r.pick(FRAGS)).collect()
        };
        let src = format!("---\n{yaml}\n---\nbody\n");
        let kinds: Vec<FieldKind> = (0..3).map(|_| field(&mut r).0).collect();
        let run = std::panic::catch_unwind(|| {
            let mut errors = Vec::new();
            match split(&src) {
                Err(e) => errors.push(e),
                Ok(s) => {
                    for (_, fm) in s.front.into_iter().flatten() {
                        for k in kinds.iter().chain([&FieldKind::Json]) {
                            errors.extend(typed(&fm, k).err());
                        }
                    }
                }
            }
            errors
        });
        match run {
            Err(_) => failures.push(format!("panicked on {src:?}")),
            Ok(errors) => failures.extend(
                errors
                    .into_iter()
                    // escaped once, as push prints the line
                    .filter(|e| crate::content::out::shown(e).contains(char::is_control))
                    .map(|e| format!("{e:?} from {src:?}")),
            ),
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {CASES} failed; first:\n{}",
        failures.len(),
        failures[..failures.len().min(5)].join("\n\n")
    );
}
