//! `POST /api/{collection}/{id}/share` and `/api/globals/{slug}/share`: a share link, which
//! shows one draft to someone without an account.
#![cfg_attr(not(test), expect(dead_code, reason = "the mint routes call it"))]

use std::time::Duration;

use serde_json::Value;

use crate::ApiError;

/// What a share body asks for: how long the link lasts, and a note to tell it apart.
#[derive(Debug, PartialEq)]
struct ShareAsk {
    expires_in: Duration,
    note: Option<String>,
}

/// How long a link lasts unless asked: long enough to send and open, short enough that one
/// sent to the wrong person is soon useless.
const DEFAULT_EXPIRES_IN: u64 = 15 * 60;
/// A week: the longest review a link is for.
const MAX_EXPIRES_IN: u64 = 7 * 24 * 60 * 60;
const MAX_NOTE: usize = 200;

/// The bidi controls a note refuses beside `char::is_control`'s C0 and C1: shown to other
/// people in lists, a note mustn't reorder the text around it.
const BIDI: [char; 11] = [
    '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}',
    '\u{2067}', '\u{2068}', '\u{2069}',
];

/// The body: nothing, or `{"expiresIn": seconds, "note": text}`, either left out. Read by
/// hand, never coerced: `expiresIn` must be a JSON integer (`1e3` and `1000.0` are floats).
fn ask(body: &[u8]) -> Result<ShareAsk, ApiError> {
    let mut ask = ShareAsk {
        expires_in: Duration::from_secs(DEFAULT_EXPIRES_IN),
        note: None,
    };
    if body.is_empty() {
        return Ok(ask);
    }
    let bad = |m: &str| ApiError::BadRequest(m.into());
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(body) else {
        return Err(bad("The body must be a JSON object."));
    };
    for (key, value) in body {
        match key.as_str() {
            "expiresIn" => {
                let secs = value
                    .as_u64()
                    .filter(|s| (60..=MAX_EXPIRES_IN).contains(s))
                    .ok_or_else(|| bad("expiresIn can be 60 to 604800 seconds (7 days)."))?;
                ask.expires_in = Duration::from_secs(secs);
            }
            "note" => {
                let note = value
                    .as_str()
                    .filter(|n| {
                        n.chars().count() <= MAX_NOTE
                            && !n.chars().any(|c| c.is_control() || BIDI.contains(&c))
                    })
                    .ok_or_else(|| {
                        bad("note can be at most 200 characters, with no control or bidi characters.")
                    })?;
                ask.note = Some(note.to_owned());
            }
            _ => {
                return Err(bad(&format!(
                    "`{key}` isn't asked here; send expiresIn and note."
                )));
            }
        }
    }
    Ok(ask)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// The spec's bidi controls, listed apart from the parser's so the two are checked
    /// against each other.
    const BIDI_SENT: [char; 11] = [
        '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
        '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    ];

    /// An `expiresIn` value as JSON text, and the seconds it asks for when it's valid.
    fn expires_in(rng: &mut Rng) -> (String, Option<u64>) {
        let digits = |rng: &mut Rng, len: usize| -> String {
            (0..len)
                .map(|_| char::from(b'0' + rng.n(10) as u8))
                .collect()
        };
        match rng.n(9) {
            0 | 1 => {
                let n = rng.n(700_000) as u64;
                (n.to_string(), (60..=604_800).contains(&n).then_some(n))
            }
            2 => (format!("-{}", rng.n(1_000_000)), None),
            3 => (format!("{}.{}", rng.n(700_000), rng.n(10)), None),
            4 => (
                rng.pick(&["1e3", "1E3", "9e2", "1000.0", "6e1"]).into(),
                None,
            ),
            5 => (format!("\"{}\"", rng.n(700_000)), None),
            6 => (rng.pick(&["null", "true", "[]", "{}"]).into(), None),
            // Past u64, or far past the cap: never coerced into range.
            7 => {
                let len = 19 + rng.n(30);
                (format!("1{}", digits(rng, len)), None)
            }
            // A leading zero isn't JSON; a run that is reads as its value.
            _ => {
                let len = 1 + rng.n(25);
                let d = digits(rng, len);
                let secs = (d.len() == 1 || !d.starts_with('0'))
                    .then(|| d.parse::<u64>().ok())
                    .flatten()
                    .filter(|n| (60..=604_800).contains(n));
                (d, secs)
            }
        }
    }

    /// A random char: plain, accented, emoji, a control (C0, DEL, C1), a bidi control, or
    /// one JSON escapes.
    fn char_of(rng: &mut Rng) -> char {
        match rng.n(10) {
            0..=2 => char::from(b'a' + rng.n(26) as u8),
            3 => 'é',
            4 => '🙂',
            5 => ['"', '\\', ' ', '/'][rng.n(4)],
            6 => char::from(rng.n(0x20) as u8),
            7 => ['\u{7f}', char::from_u32(0x80 + rng.n(0x20) as u32).unwrap()][rng.n(2)],
            8 => BIDI_SENT[rng.n(BIDI_SENT.len())],
            _ => '中',
        }
    }

    /// A `note` value as JSON text, and the note when it's valid.
    fn note(rng: &mut Rng) -> (String, Option<String>) {
        if rng.n(8) == 0 {
            return (rng.pick(&["null", "3", "[]", "{}", "true"]).into(), None);
        }
        // Mostly plain, so the valid side is well covered.
        let len = rng.n(261);
        let plain = rng.n(2) == 0;
        let s: String = (0..len)
            .map(|_| match plain {
                true => ['a', 'é', '🙂', ' '][rng.n(4)],
                false => char_of(rng),
            })
            .collect();
        let ok = s.chars().count() <= 200
            && !s.chars().any(|c| c.is_control() || BIDI_SENT.contains(&c));
        (serde_json::to_string(&s).unwrap(), ok.then_some(s))
    }

    #[test]
    fn a_share_body_is_read_exactly_or_refused() {
        let mut rng = Rng(0x5eed_5a4e_2026_1202);
        let mut oks = 0;
        for case in 0..2000 {
            let mut ok = true;
            let mut want = ShareAsk {
                expires_in: Duration::from_secs(900),
                note: None,
            };
            let body = match rng.n(20) {
                0 => String::new(),
                1 => {
                    ok = false;
                    rng.pick(&["[]", "null", "900", "\"x\"", "{", "{\"expiresIn\": }"])
                        .into()
                }
                _ => {
                    let mut parts = Vec::new();
                    if rng.n(3) > 0 {
                        let (text, secs) = expires_in(&mut rng);
                        ok &= secs.is_some();
                        want.expires_in = Duration::from_secs(secs.unwrap_or(0));
                        parts.push(format!("\"expiresIn\": {text}"));
                    }
                    if rng.n(3) > 0 {
                        let (text, sent) = note(&mut rng);
                        ok &= sent.is_some();
                        want.note = sent;
                        parts.push(format!("\"note\": {text}"));
                    }
                    if rng.n(6) == 0 {
                        ok = false;
                        let key = rng.pick(&["rotate", "expires_in", "Note", "x", "", "url"]);
                        parts.push(format!("\"{key}\": 1"));
                    }
                    if rng.n(2) == 0 {
                        parts.reverse();
                    }
                    format!("{{{}}}", parts.join(", "))
                }
            };
            let got = ask(body.as_bytes());
            match (ok, got) {
                (true, Ok(got)) => {
                    assert_eq!(got, want, "case {case}: {body}");
                    oks += 1;
                }
                (false, Err(ApiError::BadRequest(_))) => {}
                (_, got) => panic!("case {case}: {body}: {got:?}"),
            }
        }
        assert!(oks > 200, "only {oks} bodies were valid");
    }
}
