//! Export (S4): what a spreadsheet gets.

use std::borrow::Cow;

/// A text cell as a spreadsheet may open it safely (#238): one starting `=`, `+`, `-`, `@`,
/// tab or carriage return, which a spreadsheet would run as a formula, gets a leading `'`;
/// so does one already starting `'` and one of those, so an import that strips one `'`
/// gets back exactly what was exported [M18]. Numbers aren't text cells: `-5` stays.
pub(crate) fn escape_cell(s: &str) -> Cow<'_, str> {
    let trigger = |c: Option<char>| matches!(c, Some('=' | '+' | '-' | '@' | '\t' | '\r'));
    let mut chars = s.chars();
    let first = chars.next();
    if trigger(first) || (first == Some('\'') && trigger(chars.next())) {
        Cow::Owned(format!("'{s}"))
    } else {
        Cow::Borrowed(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_cell_rules() {
        for (cell, want) in [
            ("=x", "'=x"),
            ("+x", "'+x"),
            ("-x", "'-x"),
            ("@x", "'@x"),
            ("\tx", "'\tx"),
            ("\rx", "'\rx"),
            ("'=x", "''=x"),
            ("'x", "'x"),
            ("x", "x"),
            ("", ""),
            ("a=b", "a=b"),
        ] {
            assert_eq!(escape_cell(cell), want, "{cell:?}");
        }
    }
}
