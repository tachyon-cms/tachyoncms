//! Untrusted text (file names, server words) made safe to print: every line the client
//! commands print goes through [`shown`].

/// `s` with every character that could hide or fake text escaped: controls (`\n`,
/// `\u{7}`), every format character (Cf: bidi controls like U+202E, zero-width ones, the
/// BOM, tag characters), and the line and paragraph separators. A `\` is written `\\`, so
/// an escape can't be faked by text that spells one. Every line a push prints goes through
/// it once: file names and server text are untrusted.
pub fn shown(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.extend(c.escape_debug()),
            c if hides(c) => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
    }
    out
}

/// Unicode's format characters (Cf, as of 15.1), and the line (Zl) and paragraph (Zp)
/// separators. Hand-listed: the standard library has no general category, and a crate for
/// it isn't worth adding for one list.
fn hides(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}'
        | '\u{890}'..='\u{891}' | '\u{8e2}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
        | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206f}'
        | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{110bd}' | '\u{110cd}'
        | '\u{13430}'..='\u{1343f}' | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0001}' | '\u{e0020}'..='\u{e007f}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shown_escapes_control_and_bidi_characters() {
        assert_eq!(shown("a\nb\u{7}"), "a\\nb\\u{7}");
        assert_eq!(shown("evil\u{202e}gpj.md"), "evil\\u{202e}gpj.md");
        assert_eq!(
            shown("\u{200b}\u{2066}\u{feff}"),
            "\\u{200b}\\u{2066}\\u{feff}"
        );
        // Line and paragraph separators, tag characters and the rest of Cf.
        assert_eq!(shown("\u{2028}\u{2029}"), "\\u{2028}\\u{2029}");
        assert_eq!(shown("\u{e0041}\u{e0001}"), "\\u{e0041}\\u{e0001}");
        assert_eq!(shown("\u{600}\u{ad}\u{1d173}"), "\\u{600}\\u{ad}\\u{1d173}");
        // A backslash is doubled, so text spelling an escape reads apart from one.
        assert_eq!(shown("a\\nb"), "a\\\\nb");
        assert_ne!(shown("a\\nb"), shown("a\nb"));
        // Escaped once: quotes and apostrophes stay as they are.
        assert_eq!(shown("can't \"x\""), "can't \"x\"");
        assert_eq!(shown("café ✗ posts/a"), "café ✗ posts/a");
    }
}
