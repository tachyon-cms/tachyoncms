/** Whether the server takes `href` (`safe_href` in `richtext/mod.rs`): `http://`, `https://`,
 * `mailto:`, `tel:` and `#` in any case, or a path starting with one `/`. Anything holding a
 * control character, whitespace or a backslash is refused outright, since browsers strip or
 * rewrite those (`java\tscript:`, `/\host`). Whitespace is Unicode's White_Space, as Rust's
 * `char::is_whitespace` reads it: JS's `\s` adds U+FEFF, which the server takes. Kept free of
 * TipTap, so screens that never load the editor can use it. */
export function isAllowedUri(href: unknown): boolean {
  if (typeof href !== "string" || /[\p{Cc}\p{White_Space}\\]/u.test(href)) return false;
  return /^(https?:\/\/|mailto:|tel:|#)/i.test(href) || (href.startsWith("/") && !href.startsWith("//"));
}
