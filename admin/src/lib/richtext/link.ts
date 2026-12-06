import Link from "@tiptap/extension-link";

/** Whether the server takes `href` (`safe_href` in `richtext/mod.rs`): `http://`, `https://`,
 * `mailto:`, `tel:` and `#` in any case, or a path starting with one `/`. Anything holding a
 * control character, whitespace or a backslash is refused outright, since browsers strip or
 * rewrite those (`java\tscript:`, `/\host`). */
export function isAllowedUri(href: unknown): boolean {
  if (typeof href !== "string" || /[\p{Cc}\s\\]/u.test(href)) return false;
  return /^(https?:\/\/|mailto:|tel:|#)/i.test(href) || (href.startsWith("/") && !href.startsWith("//"));
}

/** The stored `link` mark (D17): `href` or `doc` (a link to a document), and `newTab`. Never
 * followed in the editor; typed web addresses become links only when `autolink` is on. */
export const linkMark = (autolink: boolean) =>
  Link.extend({
    addAttributes() {
      return {
        href: (this.parent?.() as Record<string, unknown> | undefined)?.href,
        doc: { default: null, rendered: false },
        newTab: { default: null, rendered: false },
      };
    },
  }).configure({
    openOnClick: false,
    autolink,
    linkOnPaste: autolink,
    // `target` isn't an attribute the server keeps; the editor never opens links anyway.
    HTMLAttributes: { target: null, rel: "noopener noreferrer nofollow" },
    isAllowedUri,
    // Only a typed web address: never a bare domain or an email turned into a link by itself.
    shouldAutoLink: (url) => /^https?:\/\//i.test(url),
  });
