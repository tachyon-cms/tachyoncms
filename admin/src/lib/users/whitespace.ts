/** `s` trimmed as Rust's `str::trim` trims it, of Unicode White_Space: U+0085 goes, U+FEFF
 * stays, unlike JS `trim()`. The server trims emails and names this way. */
export const trimWhiteSpace = (s: string): string => s.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, "");
